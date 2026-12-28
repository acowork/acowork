/**
 * AgentPanelsDialog — Setup / Status / Memory / Tasks as a modal.
 *
 * Why a dialog: those panels used to be sibling tabs of the workspace in
 * the right pane, so the pane had to stay wide enough for the biggest of them
 * even when the user only wanted the file tree. They are all "tell me about
 * this bot" surfaces, read occasionally — a dialog opened from the title-bar
 * capsule costs one click and gives the workspace pane back its width.
 *
 * The nav lists the Setup panel's sections as pages of their own: the
 * session / model / router settings, the prompts & skills tree and the tool
 * lists each got a row next to Setup, and the page shows its section's title
 * as a plain heading.
 *
 * `debug` is the exception in two ways: it closes the list, and it is offered
 * only while the agent is in DevMode (see `panelsDialogTabs`) — a session
 * inspector is not a setting, so it stays out of the way until there is a
 * session. Its body is `AgentDebugPanel`, not a `RightPanel` page: that code
 * came out of the right pane together with the pane's debug tab.
 *
 * Layout mirrors `SettingsDialog` (left pill nav + main pane with a section
 * title and a close control) so the app has ONE dialog grammar. Almost every
 * body is `RightPanel`'s own, not a copy: it is given `embedded` (host owns the
 * surface) and the tab list, and renders exactly the panels this dialog offers.
 * `debug` is the exception — it renders `AgentDebugPanel` directly, because
 * that code left `RightPanel` with the pane's debug tab.
 */
import { useEffect, useMemo, useState, type ReactNode } from "react";
import {
  CalendarClock,
  Cpu,
  FileText,
  RotateCcw,
  Server,
  SlidersHorizontal,
  UserCog,
  Wrench,
  X,
} from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { useEscapeClose } from "../../hooks/useEscapeClose";
import {
  DIALOG_BACKDROP_CLASS,
  DIALOG_LARGE_FIXED_CLASS,
  DIALOG_SHEET_CLASS,
} from "../../lib/dialogChrome";
import { cn } from "../../lib/utils";
import { interactiveHover, listRowSelectedTint } from "../../lib/ui-styles";
import { getGatewayUrl } from "../../lib/config";
import {
  isExternalAgent,
  policyFromAgentMeta,
} from "../../lib/externalUi";
import { useAgentStore } from "../../stores/agentStore";
import { useGatewayStore } from "../../stores/gatewayStore";
import { useMcpStore } from "../../stores/mcpStore";
import { MEMORY_MCP_SERVER } from "../../lib/toolInventory";
import { useLayoutStore, type PanelTab } from "../../stores/layoutStore";
import { memoryTabAvailable, panelsDialogTabsForTarget } from "../layout/rightPanelGate";
import { OutlineSettingsIcon } from "../common/SettingsIcon";
import { OutlineGaugeIcon } from "../common/GaugeIcon";
import { OutlineDatabaseIcon } from "../common/DatabaseIcon";
import { OutlineBugIcon } from "../common/BugIcon";
import { Dropdown } from "../common/Dropdown";
import { AgentDebugPanel } from "../debug/AgentDebugPanel";
import { RightPanel } from "./RightPanel";

type SubagentCatalogEntry = {
  name: string;
  display_name?: string;
  origin?: string;
  /** ADR-135 D17: `chat` | `execute` | `worker` — derived from position. */
  agent_role?: string;
  /** ADR-135 D19: builtin tools this definition declares and its role drops. */
  dropped_tools?: string[];
};

const NAV_ICONS: Partial<Record<PanelTab, ReactNode>> = {
  setup: <OutlineSettingsIcon className="h-4 w-4" />,
  permissions: <UserCog className="h-4 w-4" />,
  schedules: <CalendarClock className="h-4 w-4" />,
  sessionParams: <SlidersHorizontal className="h-4 w-4" />,
  modelParams: <Cpu className="h-4 w-4" />,
  promptsSkills: <FileText className="h-4 w-4" />,
  builtinTools: <Wrench className="h-4 w-4" />,
  mcpServers: <Server className="h-4 w-4" />,
  status: <OutlineGaugeIcon className="h-4 w-4" />,
  memory: <OutlineDatabaseIcon className="h-4 w-4" />,
  debug: <OutlineBugIcon className="h-4 w-4" />,
};

export function AgentPanelsDialog() {
  const { t } = useTranslation();
  const open = useLayoutStore((s) => s.panelsDialogOpen);
  const setOpen = useLayoutStore((s) => s.setPanelsDialogOpen);
  const activeTab = useLayoutStore((s) => s.activePanelTab);
  const setActiveTab = useLayoutStore((s) => s.setActivePanelTab);
  const setupTarget = useLayoutStore((s) => s.setupTarget);
  const setSetupTarget = useLayoutStore((s) => s.setSetupTarget);
  const requestSetupReset = useLayoutStore((s) => s.requestSetupReset);
  const selectedAgentId = useAgentStore((s) => s.selectedAgentId);
  const close = () => {
    setSetupTarget(null);
    setOpen(false);
  };
  useEscapeClose(open, close);

  const [subagents, setSubagents] = useState<SubagentCatalogEntry[]>([]);

  // Whether the Debug page may be offered. Derived here rather than taken as a
  // prop: the dialog already subscribes to the selection, and AppLayout's own
  // `isDebugMode` would otherwise have to be threaded in for the same fact.
  const debugMode = useAgentStore((s) =>
    s.selectedAgentId ? s.agents[s.selectedAgentId]?.meta.debug_state === "enabled" : false,
  );
  const selectedMeta = useAgentStore((s) =>
    s.selectedAgentId ? s.agents[s.selectedAgentId]?.meta : undefined,
  );
  const externalPolicy = useMemo(
    () => (selectedMeta ? policyFromAgentMeta(selectedMeta) : null),
    [selectedMeta],
  );
  const externalTrack = isExternalAgent(selectedMeta);
  // Whether the Memory page may be offered. Same gate the rail tile used
  // (`memoryTabAvailable`): the memory service is up and this agent's memory
  // MCP switch is on. It was missing here, so the nav listed Memory for an
  // agent with the switch off and clicking it bounced straight back to Status
  // (AppLayout's fall-back effect) — a dead row.
  const agentAlive = useAgentStore((s) =>
    s.selectedAgentId ? s.agents[s.selectedAgentId]?.meta.alive === true : false,
  );
  const memoryServiceReady = useGatewayStore((s) => s.memoryService?.ready ?? false);
  // `undefined` = `active_names` not read yet → `null`, which the gate reads as
  // "leave the entry alone" instead of blinking it out on every agent switch.
  // The read itself is AppLayout's (it owns the same fact for the fall-back).
  const activeMcpServers = useMcpStore((s) =>
    selectedAgentId ? s.activeServers[selectedAgentId] : undefined,
  );
  // ADR-135 D15: the target decides which Setup pages exist (the primary-only
  // ones are hidden for a subagent). design 40: external surfaces drop
  // Host-product pages; the memory gate decides whether Memory is drawn.
  const tabs = panelsDialogTabsForTarget(debugMode, setupTarget, {
    externalTrack,
    surfaces: externalPolicy?.surfaces ?? null,
    memoryAvailable: memoryTabAvailable({
      agentRunning: agentAlive,
      memoryServiceReady,
      memoryMcpActive: activeMcpServers
        ? activeMcpServers.includes(MEMORY_MCP_SERVER)
        : null,
    }),
  });
  const current = tabs.includes(activeTab) ? activeTab : tabs[0];

  // ADR-135 D15: catalog for Primary | subagent:… dropdown.
  useEffect(() => {
    if (!open || !selectedAgentId) return;
    let cancelled = false;
    fetch(`${getGatewayUrl()}/api/agents/${selectedAgentId}/subagents`)
      .then((r) => (r.ok ? r.json() : null))
      .then((body) => {
        if (cancelled || !body) return;
        const list = Array.isArray(body.subagents) ? body.subagents : [];
        setSubagents(
          list
            .filter((e: SubagentCatalogEntry) => e?.name)
            .map((e: SubagentCatalogEntry) => ({
              name: e.name,
              display_name: e.display_name,
              origin: e.origin,
              agent_role: e.agent_role,
              dropped_tools: e.dropped_tools,
            })),
        );
      })
      .catch(() => {
        if (!cancelled) setSubagents([]);
      });
    return () => {
      cancelled = true;
    };
  }, [open, selectedAgentId]);

  // The remembered tab can be one this dialog does not carry (`workspace`,
  // the pre-dialog default). Land it on a real one so the memory panel's
  // "am I on screen?" gate and the nav highlight agree with what renders.
  useEffect(() => {
    if (open && !tabs.includes(activeTab)) setActiveTab(tabs[0]);
  }, [open, activeTab, tabs, setActiveTab]);

  // Drop onto a visible page when switching to a subagent target.
  useEffect(() => {
    if (setupTarget && !tabs.includes(activeTab)) setActiveTab(tabs[0] ?? "setup");
  }, [setupTarget, tabs, activeTab, setActiveTab]);

  if (!open || !selectedAgentId) return null;

  // ADR-135 D19: a chat agent's forbidden face wins over its own manifest
  // silently, so a chat target configured with `shell` reads as merely broken.
  // The list the runtime dropped is the only honest thing to show, and it is
  // shown where the target is picked because that is where it was picked.
  const targetEntry = subagents.find((s) => s.name === setupTarget);
  const droppedTools =
    targetEntry?.agent_role === "chat" ? targetEntry.dropped_tools ?? [] : [];

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center">
      <div className={DIALOG_BACKDROP_CLASS} onClick={close} />
      <div
        role="dialog"
        aria-modal="true"
        aria-label={t("rightPanel.panelsDialog")}
        className={cn(
          DIALOG_SHEET_CLASS,
          DIALOG_LARGE_FIXED_CLASS,
          "flex w-[min(880px,92vw)] overflow-hidden",
        )}
      >
        <nav
          // `relative z-10` + `pane-shadow-right`: the seam shadow has to
          // paint over the content column after it in the DOM.
          className="pane-shadow-right relative z-10 flex w-[200px] shrink-0 flex-col gap-0.5 bg-nav-surface px-2.5 py-4"
          aria-label={t("rightPanel.panelsDialog")}
        >
          {tabs.map((id) => {
            const isCurrent = id === current;
            return (
              <button
                key={id}
                type="button"
                onClick={() => setActiveTab(id)}
                aria-current={isCurrent ? "page" : undefined}
                className={cn(
                  "flex w-full items-center gap-2.5 rounded-full px-3 py-[9px] text-left text-[length:var(--ui-text-chrome)] font-medium leading-none transition-colors",
                  isCurrent
                    ? `${listRowSelectedTint} text-text-primary`
                    : `text-text-primary ${interactiveHover}`,
                )}
              >
                <span className="shrink-0 text-text-secondary" aria-hidden>
                  {NAV_ICONS[id]}
                </span>
                <span className="flex min-w-0 flex-1 items-center gap-1.5">
                  <span className="min-w-0 truncate">{t(`rightPanel.${id}`)}</span>
                </span>
              </button>
            );
          })}

          {/* Reset is a bot-level action, not a page: it clears every config
              field at once. It sits last in the nav, below the pages. */}
          <div className="my-2 h-px shrink-0 bg-border-divider" aria-hidden />
          <button
            type="button"
            onClick={requestSetupReset}
            data-testid="panels-dialog-reset"
            className={cn(
              "flex w-full items-center gap-2.5 rounded-full px-3 py-[9px] text-left text-[length:var(--ui-text-chrome)] font-medium leading-none text-text-secondary transition-colors",
              interactiveHover,
            )}
          >
            <span className="shrink-0 text-text-secondary" aria-hidden>
              <RotateCcw className="h-4 w-4" />
            </span>
            <span className="min-w-0 flex-1 truncate">
              {t("agentSetup.resetToDefaults")}
            </span>
          </button>
        </nav>

        {/* The dialog's content column is a PLANE, not the sheet's brightest
            surface: its cards wear `bg-card-face` + `card-lift` (97 in the
            default light pack), and a 97 card on a 100 `modal-surface` is a
            well, not a lift. 95 = the same plane the chat body and the
            workflow canvas sit on, so the settings ladder (rail / plane /
            face) matches the main window instead of inverting it. */}
        <div className="dialog-content-pane dialog-panel-surface relative flex h-full min-h-0 min-w-0 flex-1 flex-col overflow-hidden bg-page-bg">
          <div className="flex shrink-0 items-center justify-between gap-2 px-7 pb-4 pt-[22px] pr-14">
            <h2 className="min-w-0 flex-1 truncate text-xl font-bold tracking-tight text-text-primary">
              {t(`rightPanel.${current}`)}
            </h2>
            {subagents.length > 0 && (
              <div className="flex shrink-0 items-center gap-2 text-[length:var(--ui-text-chrome)] text-text-secondary">
                <span className="shrink-0">{t("agentSetup.setupTarget")}</span>
                <Dropdown
                  data-testid="setup-target-select"
                  aria-label={t("agentSetup.setupTarget")}
                  size="small"
                  className="w-auto min-w-[8rem] max-w-[14rem]"
                  value={setupTarget ?? ""}
                  onChange={(v) => setSetupTarget(v === "" ? null : v)}
                  options={[
                    {
                      value: "",
                      label: t("agentSetup.setupTargetPrimary"),
                    },
                    ...subagents.map((s) => ({
                      value: s.name,
                      label: s.display_name
                        ? `${s.display_name}${s.origin ? ` · ${s.origin}` : ""}`
                        : s.origin
                          ? `${s.name} · ${s.origin}`
                          : s.name,
                    })),
                  ]}
                />
              </div>
            )}
          </div>
          <button
            type="button"
            onClick={close}
            aria-label={t("common.close")}
            className={cn(
              "absolute right-4 top-4 z-10 flex h-8 w-8 items-center justify-center rounded-lg text-text-secondary transition-colors hover:text-text-primary",
              interactiveHover,
            )}
          >
            <X className="h-[18px] w-[18px]" />
          </button>

          {droppedTools.length > 0 && (
            <div
              role="note"
              data-testid="chat-dropped-tools"
              className="mx-7 mb-4 rounded-[14px] border border-[var(--color-warning)]/40 bg-[var(--color-warning)]/10 px-4 py-3 text-[length:var(--ui-text-chrome)] text-text-secondary"
            >
              {t("agentSetup.chatDroppedTools", { tools: droppedTools.join(", ") })}
            </div>
          )}

          {/* `debug` is its own surface, not a `RightPanel` page: the body
              moved out of that component with the pane it used to live in
              (see `AgentDebugPanel`). Every other page is still one of
              `RightPanel`'s. */}
          {current === "debug" ? (
            <AgentDebugPanel />
          ) : (
            <RightPanel
              embedded
              tabs={tabs}
              activeTab={current}
              onTabChange={setActiveTab}
            />
          )}
        </div>
      </div>
    </div>
  );
}