/**
 * AgentDebugPanel — the bot's Debug page (DevMode switch + what it produces).
 *
 * The surface used to be the right pane's `debug` tab, inlined in
 * `RightPanel.tsx`. Two facts moved it out:
 *
 *   1. The right pane keeps only `workspace` now; every "tell me about this
 *      bot" surface lives in `AgentPanelsDialog`. A ~300-line body that no
 *      pane can render does not belong inside a pane component.
 *   2. Debug is off by default and rarely used, so its nav entry is the last
 *      one AND hidden until the agent is actually in DevMode
 *      (`panelsDialogTabs`) — a session inspector is not a setting.
 *
 * What the page shows is driven by ONE fact, the agent's `debug_state`
 * (ADR-048 follow-up: `"enabled"` covers both startup `--dev-mode` and the
 * runtime enable below):
 *
 *   - off                  → only the switch, i.e. the way in
 *   - on, not attached     → "debug connection lost"
 *   - on, attached         → session state, context snapshots, compression log
 *
 * Turning the switch on flips DevMode at the Runtime (`enable_agent_debug` →
 * `POST /api/agents/{id}/debug/enable`, no agent restart) and attaches the
 * debug session; turning it off tears both down through
 * `useDebugStore.disableDebugMode()`. The gate hides this page until DevMode is
 * already on, so in practice the switch is the way OUT; it keeps both
 * directions because the panel is the only place that owns the whole
 * DevMode round-trip, and the enable path is what a caller needs when DevMode is
 * switched on from elsewhere and this page then opens. The attach/detach lifecycle itself lives
 * in `useAgentDebugSession` (mounted app-wide), so a session stays live —
 * `DebugPausedBanner` in the chat reads the same store — while this page is
 * closed.
 */
import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  Bug,
  ChevronLeft,
  ChevronRight,
  Pause,
  Play,
  RefreshCw,
  RotateCcw,
  Square,
  StepForward,
  WifiOff,
} from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { useAgentStore } from "../../stores/agentStore";
import { useChatStore } from "../../stores/chatStore";
import { useDebugStore } from "../../stores/debugStore";
import { useSettingsStore } from "../../stores/settingsStore";
import { log } from "../../lib/logger";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import { Switch } from "../common/Switch";
import { ExpandableRow, ListBox } from "../common/list";
import { CompressionHistoryCard } from "./CompressionHistoryCard";
import { ControlButton, SnapshotNode, StateLabel } from "./DebugPanel";

/** Iterations per snapshot page. A long session can hold dozens; paging keeps
 *  the compression-history card from being pushed out of the page. */
const SNAPSHOT_PAGE_SIZE = 20;

export function AgentDebugPanel() {
  const { t } = useTranslation();
  const { selectedAgentId } = useAgentStore();
  const selectedAgent = useAgentStore((s) =>
    s.selectedAgentId ? s.agents[s.selectedAgentId]?.meta : undefined,
  );
  // Design doc 24 §8.2 (F7): the debug RPC tunnels through the Gateway
  // `/api/debug/*` endpoints, which the relay's remote guard 404s on purpose.
  // DevMode stays a same-machine / LAN feature — in relay mode the switch is
  // disabled so the user is not invited to enable a session that can never
  // attach.
  const debugRemoteUnavailable = useSettingsStore((s) => s.gatewayMode === "relay");
  const activeSessionId = useChatStore((s) =>
    selectedAgentId ? s.agentStates[selectedAgentId]?.activeSessionId ?? null : null,
  );
  const contextUsage = useChatStore((s) => {
    if (!selectedAgentId) return null;
    const agent = s.agentStates[selectedAgentId];
    if (!agent?.activeSessionId) return null;
    return agent.sessionStates?.[agent.activeSessionId]?.contextUsage ?? null;
  });

  const {
    connected,
    debugAgentId,
    sessionStates,
    disableDebugMode,
    resume,
    pause: pauseDebug,
    step,
    stop,
    restart,
    getSection,
    rewind,
    reExecute,
    patchContext,
  } = useDebugStore();
  const sessionDebugState = activeSessionId ? sessionStates[activeSessionId] : null;
  const iteration = sessionDebugState?.iteration ?? 0;
  const phase = sessionDebugState?.phase ?? "Idle";
  const debugState = sessionDebugState?.debugState ?? "Stepping";
  const promptTokens = sessionDebugState?.promptTokens ?? 0;
  const completionTokens = sessionDebugState?.completionTokens ?? 0;
  const snapshots = sessionDebugState?.snapshots ?? [];
  const sectionCache = sessionDebugState?.sectionCache ?? new Map();
  const hasPendingPatches = sessionDebugState?.hasPendingPatches ?? false;

  const debugEnabled = selectedAgent?.debug_state === "enabled";

  // ADR-048 follow-up: in-flight flags for the DevMode enable / disable
  // round-trips. The Runtime side is idempotent, but `fetchAgents()` would
  // race with itself on a double-click, so the switch stays disabled while a
  // request is out.
  const [enablingDebug, setEnablingDebug] = useState(false);
  const [disablingDebug, setDisablingDebug] = useState(false);

  // Section expansion / in-place editing of a snapshot's prompt parts.
  const [expandedSections, setExpandedSections] = useState<Set<string>>(new Set());
  const [loadedSections, setLoadedSections] = useState<Set<string>>(new Set());
  const [editingSection, setEditingSection] = useState<{
    iteration: number;
    section: string;
    original: string;
    current: string;
  } | null>(null);

  // Context-snapshots level-1 collapse: the card header toggles the whole
  // body (the grammar every panel card uses). Default open — the page exists
  // to show it.
  const [snapshotsOpen, setSnapshotsOpen] = useState(true);
  const [snapshotPage, setSnapshotPage] = useState(0);
  const snapshotTotalPages = Math.max(1, Math.ceil(snapshots.length / SNAPSHOT_PAGE_SIZE));
  const snapshotStart = snapshotPage * SNAPSHOT_PAGE_SIZE;
  const pageSnapshots = snapshots.slice(snapshotStart, snapshotStart + SNAPSHOT_PAGE_SIZE);
  // Clamp back to the last page when the list shrinks (session switch /
  // reload) and the current page no longer exists.
  useEffect(() => {
    if (snapshotPage >= snapshotTotalPages) {
      setSnapshotPage(Math.max(0, snapshotTotalPages - 1));
    }
  }, [snapshotPage, snapshotTotalPages]);

  const toggleSection = useCallback(
    async (snapIteration: number, section: string) => {
      const key = `${snapIteration}:${section}`;
      setExpandedSections((prev) => {
        const next = new Set(prev);
        if (next.has(key)) {
          next.delete(key);
        } else {
          next.add(key);
          if (!loadedSections.has(key)) {
            getSection(activeSessionId, snapIteration, section);
            setLoadedSections((l) => new Set(l).add(key));
          }
        }
        return next;
      });
    },
    [activeSessionId, getSection, loadedSections],
  );

  const enableDebug = async () => {
    if (!selectedAgentId) return;
    setEnablingDebug(true);
    try {
      log.debug("[AgentDebugPanel] enable_agent_debug: invoking", { agentId: selectedAgentId });
      await invoke<{ enabled: boolean; already_enabled: boolean; debug_port: number }>(
        "enable_agent_debug",
        { agentId: selectedAgentId, debugPort: 0 },
      );
      log.debug("[AgentDebugPanel] enable_agent_debug: invoke ok, refreshing agents");
      await useAgentStore.getState().fetchAgents();
      // Attach synchronously: `useAgentDebugSession` only reacts after the
      // refreshed `debug_state` commits, so relying on it alone would leave
      // `connected` false for a frame and flash "debug connection lost".
      useDebugStore.getState().connect(selectedAgentId);
    } catch (err) {
      log.error("[AgentDebugPanel] enable_agent_debug failed:", err);
    } finally {
      setEnablingDebug(false);
    }
  };

  const disableDebug = async () => {
    if (disablingDebug) return;
    setDisablingDebug(true);
    try {
      log.debug("[AgentDebugPanel] exit_debug: invoking disableDebugMode");
      await disableDebugMode();
      log.debug("[AgentDebugPanel] exit_debug: disableDebugMode ok");
    } catch (err) {
      log.error("[AgentDebugPanel] exit_debug failed:", err);
    } finally {
      setDisablingDebug(false);
    }
  };

  return (
    <OverlayScrollbar dataTabScroll className="min-h-0 flex flex-1 flex-col bg-right-panel">
      {!selectedAgent?.alive ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-3 p-6 text-sm text-text-tertiary ">
          <Bug className="h-5 w-5" />
          <span className="text-center">{t("rightPanel.noAgentDebug")}</span>
        </div>
      ) : (
        <div className="p-3 space-y-3">
          {/* The switch is the way in AND the way out of DevMode, and it keeps
              the app's row grammar: label on the leading edge, toggle on the
              trailing one (`Switch`'s default `labelPosition="left"` makes the
              row `w-full justify-between`). Debug is off by default, so this
              row is the whole page until the operator turns it on.

              Height contract — must render at the same total pixel height as
              the level-1 collapsible cards below (the context snapshots card).
              Tailwind defaults to `box-sizing: border-box`, so a bar that owns
              its own border cannot use `min-h-[36px]` and expect to match
              ExpandableRow's `min-h-[36px]` header — the border eats 2px.
              Those cards are `ListBox (1+1 border) + ExpandableRow header
              (36px) = 38px`, so this bar targets 38px. `px-3` matches the
              ExpandableRow header so the inset reads identical across the
              page. */}
          <div className="flex min-h-[38px] items-center rounded-md border border-border-outer bg-panel-block px-3">
            <Switch
              checked={debugEnabled}
              onChange={async (checked) => {
                if (checked) await enableDebug();
                else await disableDebug();
              }}
              disabled={enablingDebug || disablingDebug || debugRemoteUnavailable}
              size="sm"
              label={
                debugRemoteUnavailable
                  ? t("rightPanel.debugRemoteUnavailable")
                  : enablingDebug
                    ? t("rightPanel.enteringDebug")
                    : disablingDebug
                      ? t("rightPanel.exitingDebug")
                      : t("rightPanel.debug")
              }
            />
          </div>

          {/* Session controls — only once DevMode is on. `Pause` doubles as
              resume/restart depending on where the session is stopped. */}
          {debugEnabled && (
            <div className="flex min-h-[38px] items-center gap-1 rounded-md border border-border-outer bg-panel-block px-3">
              <ControlButton
                onClick={() => {
                  if (debugState === "Paused") void resume(activeSessionId);
                  else if (debugState === "Stopped") void restart(activeSessionId);
                  else void pauseDebug(activeSessionId);
                }}
                title={
                  debugState === "Paused"
                    ? "Resume (F5)"
                    : debugState === "Stopped"
                      ? t("rightPanel.buttonRestart")
                      : "Pause (F6)"
                }
                active={debugState === "Paused"}
              >
                {debugState === "Paused"
                  ? <Play className="h-3.5 w-3.5" />
                  : <Pause className="h-3.5 w-3.5" />
                }
              </ControlButton>
              <ControlButton
                onClick={() => step(activeSessionId, "iteration")}
                title={t("rightPanel.buttonStep")}
                disabled={debugState === "Stopped"}
              >
                <StepForward className="h-3.5 w-3.5" />
              </ControlButton>
              <ControlButton
                onClick={() => stop(activeSessionId)}
                title={t("rightPanel.buttonStop")}
                disabled={debugState === "Stopped"}
              >
                <Square className="h-3.5 w-3.5" />
              </ControlButton>
              <ControlButton onClick={() => restart(activeSessionId)} title={t("rightPanel.buttonRestart")} disabled={!debugAgentId}>
                <RefreshCw className="h-3.5 w-3.5" />
              </ControlButton>
              {hasPendingPatches && (
                <>
                  <div className="mx-1 h-4 w-px bg-surface-hover" />
                  <ControlButton
                    onClick={() => reExecute(activeSessionId).catch(log.error)}
                    title={t("rightPanel.buttonReExecute")}
                    active
                  >
                    <RotateCcw className="h-3.5 w-3.5" />
                  </ControlButton>
                </>
              )}
            </div>
          )}

          {/* Below the action block — only once DevMode is on. The lower cards
              (state, snapshots, compression history) are intentionally hidden
              until the operator commits to a debug session. */}
          {debugEnabled && (
            !connected ? (
              <div className="flex flex-col items-center justify-center gap-3 p-6 text-sm text-text-tertiary ">
                <WifiOff className="h-5 w-5" />
                <span className="text-center">{t("rightPanel.debugConnectionLost")}</span>
              </div>
            ) : (
              <>
                {/* State card */}
                <div className="rounded-md border border-border-outer bg-panel-block p-3">
                  <div className="grid grid-cols-2 gap-x-3 gap-y-1 text-xs">
                    <StateLabel label={t("rightPanel.iteration")} value={`#${iteration}`} />
                    <StateLabel label={t("rightPanel.phase")} value={phase} highlight />
                    <StateLabel label={t("rightPanel.tokens")} value={`${promptTokens + completionTokens}`} />
                    <StateLabel
                      label={t("rightPanel.sessionStatusLabel")}
                      value={debugState}
                      highlight={debugState !== "Running" && debugState !== "Stepping"}
                    />
                  </div>
                </div>
                {/* Context snapshots card — level-1 collapsible list: the header
                    toggles the whole snapshot list (the same interaction as
                    every panel card, default open); snapshot rows are separated
                    by the unified hairline so each iteration reads as a clear
                    list row. When there is more than one page, the empty right
                    side of the header carries the page number + arrows. */}
                <ListBox dividers={false}>
                  <ExpandableRow
                    open={snapshotsOpen}
                    onToggle={() => setSnapshotsOpen((v) => !v)}
                    title={t("rightPanel.contextSnapshots", { count: snapshots.length })}
                    ariaLabel={t("rightPanel.contextSnapshots", { count: snapshots.length })}
                    bodyClassName="rounded-b-md border-t border-border-divider bg-panel-inset"
                    trailing={
                      snapshotTotalPages > 1 ? (
                        <span
                          className="flex items-center gap-1"
                          onClick={(e) => e.stopPropagation()}
                        >
                          <button
                            type="button"
                            aria-label="Previous snapshot page"
                            disabled={snapshotPage === 0}
                            onClick={() => {
                              setSnapshotsOpen(true);
                              setSnapshotPage((p) => Math.max(0, p - 1));
                            }}
                            className="rounded p-1 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-tertiary disabled:opacity-30 disabled:hover:bg-transparent disabled:hover:text-text-disabled  dark:hover:bg-[var(--color-accent)]/15 dark:disabled:hover:bg-transparent"
                          >
                            <ChevronLeft className="h-3.5 w-3.5" />
                          </button>
                          <span className="min-w-[3ch] text-center font-mono text-10 tabular-nums text-text-tertiary ">
                            {snapshotPage + 1}/{snapshotTotalPages}
                          </span>
                          <button
                            type="button"
                            aria-label="Next snapshot page"
                            disabled={snapshotPage >= snapshotTotalPages - 1}
                            onClick={() => {
                              setSnapshotsOpen(true);
                              setSnapshotPage((p) => Math.min(snapshotTotalPages - 1, p + 1));
                            }}
                            className="rounded p-1 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-tertiary disabled:opacity-30 disabled:hover:bg-transparent disabled:hover:text-text-disabled  dark:hover:bg-[var(--color-accent)]/15 dark:disabled:hover:bg-transparent"
                          >
                            <ChevronRight className="h-3.5 w-3.5" />
                          </button>
                        </span>
                      ) : undefined
                    }
                  >
                    {snapshots.length === 0 && (
                      <div className="px-3 py-3 text-center text-xs text-text-tertiary">
                        {t("rightPanel.noSnapshots")}
                        <br />
                        {t("rightPanel.sendMessageToGenerate")}
                      </div>
                    )}
                    {pageSnapshots.length > 0 && (
                      <ListBox variant="plain">
                        {pageSnapshots.map((snap) => (
                          <SnapshotNode
                            key={snap.iteration}
                            snapshot={snap}
                            expandedSections={expandedSections}
                            sectionCache={sectionCache}
                            editingSection={editingSection}
                            onToggleSection={(section) => toggleSection(snap.iteration, section)}
                            onStartEdit={(section, original) =>
                              setEditingSection({ iteration: snap.iteration, section, original, current: original })
                            }
                            onCancelEdit={() => setEditingSection(null)}
                            onSaveEdit={(section, content) => {
                              const patches: Record<string, unknown> = {};
                              patches[section] = content;
                              patchContext(activeSessionId, patches).catch(log.error);
                              setEditingSection(null);
                            }}
                            onEditChange={(content) =>
                              setEditingSection((prev) => (prev ? { ...prev, current: content } : null))
                            }
                            onRewind={(iter) => rewind(activeSessionId, iter).catch(log.error)}
                            getSection={(sectionIteration, section) => getSection(activeSessionId, sectionIteration, section)}
                            // Anchor per-section token counts to the real, LLM-billed
                            // total for the latest call so they sum exactly to the value
                            // the user sees in the context-usage popover instead of the
                            // per-section `token_estimate` heuristic.
                            //
                            // Only after the first real LLM call (`iteration` >= 1, the
                            // runtime's per-session LLM-call counter). Before then,
                            // `context_usage.total_tokens` is a history-only estimate, so
                            // scaling the assembled section byte-shares by it produces
                            // wildly small per-section numbers (a 3.4 KB system prompt
                            // shown as ~15 tok). Without the anchor, SnapshotNode falls
                            // back to the self-consistent per-section `token_estimate`.
                            realTotalTokens={
                              contextUsage && (contextUsage.iteration ?? 0) > 0
                                ? contextUsage.total_tokens
                                : undefined
                            }
                          />
                        ))}
                      </ListBox>
                    )}
                  </ExpandableRow>
                </ListBox>
                <CompressionHistoryCard
                  agentId={selectedAgentId}
                  sessionId={activeSessionId}
                />
              </>
            )
          )}
        </div>
      )}
    </OverlayScrollbar>
  );
}
