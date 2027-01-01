import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Loader2, RefreshCw, Terminal } from "lucide-react";
import { useAgentStore } from "../../stores/agentStore";
import { useMcpStore, mcpEnsureKey, type McpEnsureStatus } from "../../stores/mcpStore";
import { getGatewayUrl } from "../../lib/config";
import { withSetupTargetQuery } from "../../lib/setupTarget";
import { with503Retry } from "../../lib/httpRetry";
import { useLayoutStore } from "../../stores/layoutStore";
import { log } from "../../lib/logger";
import { setAgentMcpTools } from "../../lib/toolInventory";
import { useTranslation } from "../../i18n/useTranslation";
import { Switch } from "../common/Switch";
import { ListBox, ListRow, ExpandableRow, Badge, EmptyState } from "../common/list";
import {
  SettingsBlock,
  SettingsRow,
  SettingsSection,
} from "../settings/SettingsSection";
import type { AgentSetupSection } from "../../stores/layoutStore";
import type {
  McpServerView,
  AgentMcpToolItem,
  McpRecommendationView,
  McpServerStatus,
} from "../../lib/types";
import { McpRecommendationGroup } from "./McpRecommendationGroup";
import { DIALOG_FRAME_CLASS, DIALOG_STD_MAX_CLASS } from "../../lib/dialogChrome";
import { cn } from "../../lib/utils";

const EMPTY_ARRAY: string[] = [];

/** Stable empty recommendation list — see `recommendedList` below. A fresh
 *  `[]` on every render would hand the recommendation card a new prop identity
 *  each time for no reason (and a "loading" list and "no suggestions" must
 *  read the same anyway, which is what the gate needs). */
const EMPTY_RECOMMENDATIONS: McpRecommendationView[] = [];

// Stable empty-object reference for Zustand selectors (see line ~178 below).
// Returning a fresh `{}` from a selector on every render trips
// `useSyncExternalStore`'s Object.is equality check → infinite re-render →
// "Maximum update depth exceeded". Module-level constants are the canonical
// Zustand workaround and mirror the EMPTY_ARRAY pattern above.
const EMPTY_OBJECT: Record<string, never> = {};

interface BuiltinToolEntry {
  name: string;
  enabled: boolean;
  /** ADR-138 D8 / ADR-029: Runtime force-enables these; Setup must not toggle. */
  protected?: boolean;
}

/** The two halves of `GET /agents/{id}/mcp-tools` the panel renders together. */
interface McpToolsPayload {
  servers: Record<string, AgentMcpToolItem[]>;
  status: Record<string, McpServerStatus>;
}

/**
 * Has the server finished its connect pass? True when its tools are back, or
 * when the Runtime no longer reports it as `connecting` (it either failed —
 * the new message is already in `status` — or it connected with an empty tool
 * list). Used by the retry poll to stop waiting.
 */
function mcpSettled(payload: McpToolsPayload, serverName: string): boolean {
  if ((payload.servers[serverName] ?? []).length > 0) return true;
  return payload.status[serverName]?.state !== "connecting";
}

// ── Sub-component: collapsible MCP server card ────────────────────────

interface McpServerCardProps {
  server: McpServerView;
  /** Friendly alias joined from the Gateway catalog by `server.name` (see
   *  the parent). The Runtime's McpServerView doesn't carry display_name
   *  (it isn't part of the MQTT McpRef push), so the Desktop resolves it
   *  client-side against the catalog it already loads. */
  displayName?: string;
  isChecked: boolean;
  /** ADR-069: complete per-tool list advertised by `server`, each row
   *  carrying `name` + `enabled` + `description`. Sourced entirely
   *  from the backend `GET /agents/{id}/mcp-tools` response — the
   *  frontend never maintains its own tool list or defaults. */
  tools: AgentMcpToolItem[];
  /** True between the Switch flip and the moment the per-server tool
   *  list (reconciled via the post-toggle `/mcp-tools` re-fetch) has
   *  settled. Drives the inline spinner so a 5s `playwright` reconnect
   *  does not look like a stuck UI. */
  loading: boolean;
  onToggleTool: (toolName: string) => void;
  onToggleServer: () => void;
  switchDisabled: boolean;
  toolSwitchDisabled: boolean;
  /** ADR-090: first-enable ensure status on THIS machine (undefined =
   *  nothing being ensured — custom/local servers, or already usable).
   *  Drives the 探测中/安装中/失败 badge and the failure detail line. */
  ensure?: McpEnsureStatus;
  /** Live connect state from the Runtime's `/mcp-tools` `server_status`.
   *  `agent_mcp_tools.json` is reconciled against the live `tools/list`, so a
   *  failed connect leaves `tools: []` — which on its own is indistinguishable
   *  from a server that exposes nothing. Absent = connected on the last pass. */
  status?: McpServerStatus;
  /** A retry for this server is in flight (POST + settle poll). Local to the
   *  panel; the Runtime's own `connecting` state takes over once the
   *  background pass starts. */
  retrying?: boolean;
  /** Re-run connect for this server. Offered whenever the server is on and
   *  has nothing to show — exactly the broken-looking states. */
  onRetry: () => void;
}

/**
 * Collapsible MCP server card (ADR-068 UX, ADR-069 data).
 *
 * Layout mirrors the Debug-panel card style:
 *   - Header row: ChevronDown/Right + server name + transport badge +
 *     activation Switch. Clicking anywhere on the header toggles
 *     collapse; the Switch stops propagation so toggling activation
 *     does not also collapse.
 *   - Body (when open): separated by `border-t`, one tool per row —
 *     name + description on the left, a unified Switch on the right
 *     (same visual contract as the Builtin Tools list). Deep left
 *     indent so the nested tools read as children of the server card.
 *
 * Default collapsed. A future enhancement could persist the open
 * state per-server in localStorage; for v1 we keep it in-memory only.
 */
export function McpServerCard({
  server,
  displayName,
  isChecked,
  tools,
  loading,
  onToggleTool,
  onToggleServer,
  switchDisabled,
  toolSwitchDisabled,
  ensure,
  status: rawStatus,
  retrying: rawRetrying,
  onRetry,
}: McpServerCardProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [showLogs, setShowLogs] = useState(false);
  // ADR-068/069 UX: the chevron is only meaningful when there is
  // actually something to expand — the server is active AND its tool
  // list is available. An inactive server (e.g. `playwright` before it
  // is enabled) or one with no reconciled tool data would otherwise
  // show a right-arrow that expands to an empty body, which reads as
  // broken. Hide the chevron in that case (ExpandableRow disabled);
  // enabling the server (PUT /mcp-servers → reconnect → reconcile)
  // materialises the tool list and the chevron appears.
  const hasExpandableBody = isChecked && tools.length > 0;
  const ensureBusy = ensure?.state === "probing" || ensure?.state === "installing";
  // A switched-off server has no connect state to report: the Runtime only
  // dials what is active, and a stale entry from before the toggle would
  // otherwise label a disabled row as failing.
  const status = isChecked ? rawStatus : undefined;
  const retrying = isChecked && rawRetrying;
  // The Runtime's own connect state, and the panel's own click. Both are
  // "waiting", and both outrank "broken" — a connecting server must not offer
  // a retry that would queue a second pass.
  const connecting = retrying || status?.state === "connecting";
  // On, settled, still no tools: broken-looking, and before this change it
  // looked healthy. `loading` covers the window between the Switch flip and
  // the first read, so this only fires once the Runtime has reported an
  // outcome.
  const emptyAndSettled = isChecked && !ensureBusy && !loading && tools.length === 0;
  const showBody = open && hasExpandableBody;
  // Note: no outer ListBox here — the caller places each server row
  // inside the MCP group card's plain body list (Debug-panel style),
  // which owns the hairline separation between rows.
  return (
    <>
      <ExpandableRow
        open={showBody}
        onToggle={() => setOpen((v) => !v)}
        disabled={!hasExpandableBody}
        title={`${displayName?.trim() || server.name}${tools.length > 0 ? ` (${tools.length})` : ""}`}
        meta={
          // Inline spinner on the right of the title — visible from the
          // moment the user flips the Switch until the post-reconcile
          // `/mcp-tools` reload settles, so a multi-second third-party
          // MCP reconnect (e.g. `playwright` ~5s) does not look like a
          // stuck UI. The spinner replaces the transport badge while
          // loading to keep the meta slot single-width and avoid a
          // layout shift when it disappears.
          ensureBusy ? (
            <LogEntryButton
              busy
              tone="busy"
              label={
                ensure?.state === "probing"
                  ? t("agentSetup.ensureProbing")
                  : t("agentSetup.ensureInstalling")
              }
              onClick={() => setShowLogs(true)}
              testId={`mcp-ensure-${server.name}`}
              hint={t("agentSetup.ensureViewLogs")}
            />
          ) : ensure?.state === "failed" ? (
            <LogEntryButton
              tone="error"
              label={t("agentSetup.ensureFailed")}
              onClick={() => setShowLogs(true)}
              testId={`mcp-ensure-${server.name}`}
              hint={t("agentSetup.ensureViewLogs")}
            />
          ) : loading ? (
            // Waiting on the pool (connect + reconcile) with no ensure attempt
            // to read — non-stdio servers land here for their whole lifetime.
            // The entry is still shown so every "spinner" has somewhere to
            // click, and the dialog is honest about the missing log.
            <LogEntryButton
              busy
              tone="busy"
              label={t("agentSetup.ensureViewLogs")}
              onClick={() => setShowLogs(true)}
              testId={`mcp-ensure-${server.name}`}
              hint={t("agentSetup.ensureViewLogs")}
            />
          ) : connecting ? (
            // A connect pass is running (the Runtime's own state, or the
            // panel's just-clicked retry). Not clickable: offering a retry
            // here would only queue a second pass behind this one.
            <span
              className="inline-flex items-center gap-1 rounded-full border border-border-divider px-1.5 py-[1px] text-10 text-text-secondary"
              data-testid={`mcp-connecting-${server.name}`}
            >
              <Loader2 className="h-3 w-3 animate-spin" aria-hidden />
              <span>{t("agentSetup.mcpConnecting")}</span>
            </span>
          ) : status?.state === "retrying" ? (
            // The Runtime failed this pass but has already armed the next one
            // on its own backoff. Saying "not connected" here would be the bug
            // that made a 3.5h outage look permanent (2026-12-06): the truth is
            // "still trying, retry N, ~Xs from now", and a manual retry is one
            // click away for a user who does not want to wait for the backoff.
            <LogEntryButton
              busy
              tone="busy"
              label={t("agentSetup.mcpRetrying", { attempt: status.attempt })}
              onClick={onRetry}
              testId={`mcp-retrying-${server.name}`}
              hint={t("agentSetup.mcpRetryInSeconds", {
                seconds: Math.max(1, Math.round(status.next_retry_in_ms / 1000)),
              })}
            />
          ) : status?.state === "failed" ? (
            // The Runtime named the failure — say it and offer the retry. The
            // message itself is in `description`.
            <LogEntryButton
              tone="error"
              label={t("agentSetup.mcpConnectFailed")}
              onClick={onRetry}
              testId={`mcp-retry-${server.name}`}
              hint={t("agentSetup.mcpRetryHint")}
              icon="retry"
            />
          ) : emptyAndSettled ? (
            // On, settled, no tools, and the Runtime reports no failure: it
            // connected and exposes nothing. Neutral tone on purpose — calling
            // this an error would be the mirror of the bug (a row claiming a
            // failure it does not have), and the retry is still there because
            // "no tools" is the one thing a user cannot verify from here.
            <LogEntryButton
              tone="busy"
              label={t("agentSetup.mcpNoTools")}
              onClick={onRetry}
              testId={`mcp-retry-${server.name}`}
              hint={t("agentSetup.mcpRetryHint")}
              icon="retry"
            />
          ) : (
            <Badge>{server.transport}</Badge>
          )
        }
        description={
          // The live connect error wins over the endpoint: it is the reason
          // the row has no tools, and it is the only place it is stated.
          (ensure?.state === "failed" && ensure.error) ||
          ((status?.state === "failed" || status?.state === "retrying") && status.error) ||
          server.command ||
          server.url ||
          ""
        }
        trailing={
          // The Switch component owns its own click handler; we stop
          // propagation so clicking the activation toggle does not
          // also collapse/expand the row.
          <span onClick={(e) => e.stopPropagation()}>
            <Switch
              checked={isChecked}
              onChange={onToggleServer}
              disabled={switchDisabled}
              size="sm"
              aria-label={server.name}
            />
          </span>
        }
        surface="inset"
        // The row carries two lines (name + endpoint), so it needs more
        // vertical room than the single-line rows the shared list style is
        // sized for — the MCP server list reads as a wall of text otherwise.
        className="py-2"
        bodyClassName="rounded-b-md border-t border-border-divider bg-panel-inset-2"
        ariaLabel={`Toggle ${server.name} tools`}
      >
        {/* Body — one row per tool, name on the left, Switch on the
            right (same visual contract as the Builtin Tools list) with a
            deep left indent so the nested tools read clearly as
            "children of the server row". Right edge stays aligned with
            the header Switch column. */}
        <ListBox variant="plain">
          {tools.map((tool) => (
            <ListRow
              key={tool.name}
              padding="nested"
              surface="inset"
              trailing={
                <Switch
                  checked={tool.enabled}
                  onChange={() => onToggleTool(tool.name)}
                  disabled={toolSwitchDisabled}
                  size="sm"
                  aria-label={tool.name}
                />
              }
            >
              <span className="block truncate font-mono text-[length:var(--ui-text-size)] font-medium text-text-secondary ">
                {tool.name}
              </span>
              {tool.description && (
                <span className="block truncate text-[length:var(--ui-text-meta)] leading-tight text-text-tertiary ">
                  {tool.description}
                </span>
              )}
            </ListRow>
          ))}
        </ListBox>
      </ExpandableRow>
      {/* The log dialog MUST live outside `ExpandableRow` children: that body
          only mounts while the row is expanded, and a server being installed
          for the first time has no tool list yet — the row is therefore never
          expandable exactly when the user needs to see progress. Portalled to
          `document.body` so the panel's scroll container cannot clip it. */}
      {showLogs &&
        createPortal(
          <EnsureLogsDialog
            serverName={displayName?.trim() || server.name}
            logs={ensure?.logs ?? EMPTY_ARRAY}
            hint={t("agentSetup.ensureLogsHint")}
            onClose={() => setShowLogs(false)}
          />,
          document.body,
        )}
    </>
  );
}

// ── Sub-component: the clickable progress/log entry (ADR-090) ─────────
//
// Everything the user waits on in this list — an install, an `npx` first
// download, a pool reconnect — must lead somewhere. A bare spinner does not:
// it cannot be clicked, so the wait looks unowned. This renders the same
// bordered pill in every waiting state (busy / failed / plain connect) and the
// border + terminal glyph are what tell the user it opens something.

interface LogEntryButtonProps {
  label: string;
  onClick: () => void;
  testId: string;
  /** Tooltip / accessible name — the click affordance, not the stuck state. */
  hint: string;
  busy?: boolean;
  tone: "busy" | "error";
  /** Glyph for the affordance: terminal = "opens logs", retry = "reconnects". */
  icon?: "terminal" | "retry";
}

function LogEntryButton({
  label,
  onClick,
  testId,
  hint,
  busy,
  tone,
  icon = "terminal",
}: LogEntryButtonProps) {
  return (
    <button
      type="button"
      onClick={(event) => {
        // The row header is its own click target (expand/collapse); opening the
        // log must not also toggle it.
        event.stopPropagation();
        onClick();
      }}
      data-testid={testId}
      aria-label={hint}
      title={hint}
      className={
        tone === "error"
          ? "inline-flex cursor-pointer items-center gap-1 rounded-full border border-[var(--color-destructive)]/50 px-1.5 py-[1px] text-10 text-[var(--color-destructive)] transition-colors hover:bg-[var(--color-destructive)]/10"
          : "inline-flex cursor-pointer items-center gap-1 rounded-full border border-border-divider px-1.5 py-[1px] text-10 text-text-secondary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text"
      }
    >
      {busy && <Loader2 className="h-3 w-3 animate-spin" />}
      <span>{label}</span>
      {icon === "retry" ? (
        <RefreshCw className="h-2.5 w-2.5 opacity-60" aria-hidden />
      ) : (
        <Terminal className="h-2.5 w-2.5 opacity-60" aria-hidden />
      )}
    </button>
  );
}

// ── Sub-component: ensure/install log dialog (ADR-090 progress) ───────
//
// Renders the Runtime's bounded ensure log (`logs` on the `/mcp-ensure`
// status payload). Kept as its own component so the row stays readable and
// the dialog can be asserted on directly in tests: it is the only place the
// user can see what a long first-time install is actually doing.

interface EnsureLogsDialogProps {
  serverName: string;
  logs: string[];
  /** Shown under the empty body — why there may be nothing to read. */
  hint?: string;
  onClose: () => void;
}

export function EnsureLogsDialog({ serverName, logs, hint, onClose }: EnsureLogsDialogProps) {
  const { t } = useTranslation();
  const logRef = useRef<HTMLPreElement>(null);
  // Live log: follow new lines unless the user scrolled up to read history.
  // `stick` starts true so the first paint lands on the newest line.
  const stickToBottom = useRef(true);
  useEffect(() => {
    const el = logRef.current;
    if (!el || !stickToBottom.current) return;
    el.scrollTop = el.scrollHeight;
  }, [logs]);
  const handleScroll = useCallback(() => {
    const el = logRef.current;
    if (!el) return;
    stickToBottom.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
  }, []);
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onClose]);

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-modal-overlay p-4"
      role="dialog"
      aria-modal="true"
      aria-label={t("agentSetup.ensureLogsTitle", { name: serverName })}
      data-testid="mcp-ensure-logs-dialog"
    >
      <div className={cn(DIALOG_FRAME_CLASS, DIALOG_STD_MAX_CLASS, "flex w-full max-w-2xl flex-col p-4")}>
        <div className="mb-3 flex items-center justify-between gap-3">
          <h3 className="text-sm font-semibold text-text">
            {t("agentSetup.ensureLogsTitle", { name: serverName })}
          </h3>
          <button
            type="button"
            onClick={onClose}
            className="rounded px-2 py-1 text-xs text-text-secondary hover:bg-[var(--color-accent)]/10"
          >
            {t("common.close")}
          </button>
        </div>
        <pre
          ref={logRef}
          onScroll={handleScroll}
          className="min-h-32 flex-1 overflow-auto whitespace-pre-wrap break-words rounded-md bg-zinc-950 p-3 font-mono text-10 leading-relaxed text-zinc-100"
          data-testid="mcp-ensure-logs-text"
        >
          {logs.length > 0
            ? logs.map((line, index) => (
                <div key={index} className="whitespace-pre-wrap break-words">
                  {line}
                </div>
              ))
            : t("agentSetup.ensureLogsWaiting")}
        </pre>
        {hint && (
          <p className="mt-2 text-[length:var(--ui-text-meta)] leading-snug text-text-tertiary">{hint}</p>
        )}
      </div>
    </div>
  );
}

// ── Component ───────────────────────────────────────────────────────────

/**
 * The two agent-scoped tool cards — "Builtin Tools" and "MCP Servers", plus
 * the package's MCP recommendations group that sits between them (ADR-104:
 * installing a recommendation moves a row *into* the switch list, so cause and
 * effect have to be on screen together).
 *
 * They used to be the whole of a standalone `Tools` rail tab. That tab is gone
 * — the same two cards now render inside the Setup panel, one level-1 card
 * among the others — so this component deliberately owns NO panel chrome: no
 * scroll root, no tab padding, no empty state. The host panel provides all
 * three (Setup renders inside its own `OverlayScrollbar` + `p-3` column and
 * already refuses to render without a selected agent). The section dividers
 * below are therefore `-mx-3`-based, exactly like the Setup panel's own
 * inter-card hairlines, so the block reads as part of that column.
 *
 * Level-1 chrome is SettingsSection (Settings dialog grammar); nested
 * McpServerCard rows may still use ExpandableRow for per-server tool lists.
 */
export function ToolsCards({ section }: { section: AgentSetupSection }) {
  const { t } = useTranslation();
  const { selectedAgentId } = useAgentStore();
  const setupTarget = useLayoutStore((s) => s.setupTarget);

  // MCP server activation — per-agent selectors.
  // The toggle list is rendered from the per-agent merged MCP list
  // (`mcp_servers_defs` = catalog ∪ local) fetched from the merged
  // /tools endpoint, so agent-installed (local) and system-injected
  // (pm) servers appear here too — not just gateway-global catalog
  // entries. Checked state comes from `activeServers` (active_names).
  const activeServers = useMcpStore((s) => selectedAgentId ? (s.activeServers[selectedAgentId] ?? EMPTY_ARRAY) : EMPTY_ARRAY);
  // Active names this machine cannot reach (the owning app is disabled or the
  // server was uninstalled). Kept as intent, so it has no card of its own —
  // without this row the user sees a tick they cannot clear and an "unknown
  // MCP server" error on every unrelated toggle.
  const unavailableServers = useMcpStore((s) => selectedAgentId ? (s.unavailableServers[selectedAgentId] ?? EMPTY_ARRAY) : EMPTY_ARRAY);
  const activationLoading = useMcpStore((s) => selectedAgentId ? (s.activationLoading[selectedAgentId] ?? false) : false);
  // Per-server reconcile-pending flags keyed by the current agent.
  // Re-evaluated on every store change so a flip in any server's flag
  // re-renders the matching card and shows/hides its spinner.
  const perServerLoading = useMcpStore((s) => selectedAgentId ? (s.perServerLoading[selectedAgentId] ?? EMPTY_OBJECT) : EMPTY_OBJECT);
  // ADR-090: ensure-usable status per server (probing/installing/failed
  // badges on the card; undefined once usable or for custom servers).
  const ensureStatus = useMcpStore((s) => s.ensureStatus);
  const mcpError = useMcpStore((s) => s.error);
  const toggleServer = useMcpStore((s) => s.toggleServer);
  const setActiveServers = useMcpStore((s) => s.setActiveServers);
  const clearServerLoading = useMcpStore((s) => s.clearServerLoading);

  // Resolve each server's friendly alias from the Gateway catalog (the
  // source of truth the user edits display_name in). The per-agent
  // McpServerView from the Runtime doesn't carry it, so join by name here.
  const catalog = useMcpStore((s) => s.catalog);
  const loadCatalog = useMcpStore((s) => s.loadCatalog);
  useEffect(() => {
    if (catalog.length === 0) void loadCatalog();
  }, [catalog.length, loadCatalog]);
  const displayNameByName = useMemo(() => {
    const m = new Map<string, string>();
    for (const c of catalog) {
      const d = c.display_name?.trim();
      if (d) m.set(c.name, d);
    }
    return m;
  }, [catalog]);

  // Per-agent MCP server definitions (catalog ∪ local) from merged /tools.
  const [mcpServerDefs, setMcpServerDefs] = useState<McpServerView[]>([]);

  // ADR-029: Builtin tools configuration
  const [builtinToolsAll, setBuiltinToolsAll] = useState<BuiltinToolEntry[]>([]);
  const [builtinSaving, setBuiltinSaving] = useState(false);

  // ADR-069: per-MCP-server complete tool list. `mcpToolsConfig` maps
  // server name → full `AgentMcpToolItem[]` (name + enabled +
  // description) fetched from `GET /agents/{id}/mcp-tools`. The
  // backend reconciles this against the live `tools/list` at connect
  // time, so the frontend simply renders what the server sends — it
  // never maintains its own tool list or defaults.
  const [mcpToolsConfig, setMcpToolsConfig] = useState<Record<string, AgentMcpToolItem[]>>({});
  // Server name → live connect state, from the same `/mcp-tools` read. A
  // failed (or in-flight) connect removes the server's tool rows entirely
  // (reconcile is against the live `tools/list`), so this is the only thing
  // that separates "could not connect" from "exposes no tools".
  const [mcpServerStatus, setMcpServerStatus] = useState<Record<string, McpServerStatus>>({});
  // Per-server retry in flight (the POST, plus the settle poll). Local on
  // purpose: it is the user's click, not a Runtime fact — the Runtime's own
  // `connecting` state takes over as soon as the background pass starts.
  const [mcpRetrying, setMcpRetrying] = useState<Record<string, boolean>>({});
  const [mcpToolsSaving, setMcpToolsSaving] = useState(false);

  // ADR-104: the package's `[[mcp_servers]]` recommendations, with the
  // lifecycle state the Runtime derived. Rendered in its own group above the
  // MCP switch list; `reloadToken` lets that group force the authoritative
  // re-read after its own mutation instead of patching local state.
  //
  // The list is stamped with the agent it was fetched for, because it arrives
  // asynchronously while this component survives an agent switch: without the
  // stamp the previous agent's suggestions would render under the new agent's
  // name for one round-trip — and, worse, would decide the recommendation
  // card's default-expand state from the wrong agent's rows. Deriving
  // `recommendations` below makes "not loaded yet" and "belongs to another
  // agent" the same value, which is exactly what the card's gate needs.
  const [recommendedList, setRecommendedList] = useState<{
    agentId: string;
    rows: McpRecommendationView[];
  } | null>(null);
  const recommendations =
    recommendedList && recommendedList.agentId === selectedAgentId
      ? recommendedList.rows
      : EMPTY_RECOMMENDATIONS;
  const setRecommendations = useCallback(
    (agentId: string, rows: McpRecommendationView[]) =>
      setRecommendedList({ agentId, rows }),
    [],
  );
  const [reloadToken, setReloadToken] = useState(0);
  const reloadTools = useCallback(() => setReloadToken((n) => n + 1), []);

  /**
   * Read the Runtime's per-server tool list **and** live connect status.
   *
   * One reader for three call sites — first mount, the config-refresh event,
   * and the retry's settle poll — because the two halves must land in the same
   * render: a retry that connects has to bring the tools back and drop the old
   * error together, or the card keeps claiming a failure it no longer has.
   *
   * Returns the parsed payload so a caller can decide from the value it just
   * stored instead of re-reading a state variable that has not re-rendered
   * yet. `ifCancelled` lets the mount path keep its "agent switched while the
   * request was in flight" guard without duplicating the fetch.
   */
  const reloadMcpTools = useCallback(
    async (ifCancelled?: () => boolean): Promise<McpToolsPayload | null> => {
      if (!selectedAgentId) return null;
      try {
        const resp = await with503Retry(
          () =>
            fetch(
              withSetupTargetQuery(
                `${getGatewayUrl()}/api/agents/${selectedAgentId}/mcp-tools`,
                useLayoutStore.getState().setupTarget,
              ),
            ),
          { tag: `ToolsCards.mcpTools(${selectedAgentId})`, logger: log },
        );
        if (!resp.ok) return null;
        const data = await resp.json();
        if (ifCancelled?.()) return null;
        const payload: McpToolsPayload = {
          servers:
            data.servers && typeof data.servers === "object"
              ? (data.servers as Record<string, AgentMcpToolItem[]>)
              : (EMPTY_OBJECT as Record<string, AgentMcpToolItem[]>),
          status:
            data.server_status && typeof data.server_status === "object"
              ? (data.server_status as Record<string, McpServerStatus>)
              : (EMPTY_OBJECT as Record<string, McpServerStatus>),
        };
        setMcpToolsConfig(payload.servers);
        setMcpServerStatus(payload.status);
        return payload;
      } catch {
        // Agent not ready / transient — the next refresh event retries. The
        // panel must not blank the list it already shows on one failed read.
        return null;
      }
    },
    [selectedAgentId],
  );

  useEffect(() => {
    if (!selectedAgentId) return;
    let cancelled = false;

    // Tools, MCP servers — fetch once from merged /tools endpoint.
    // ADR-034 Phase 5: Replaces 2 separate calls (config, mcp-servers).
    // Bug B v3 fix: the merged `/tools` endpoint proxies through the
    // Runtime and 503s during the boot window. `with503Retry` rides out
    // the transient 503 so the RightPanel/Tools tab does not have to
    // gate on `meta.lifecycle` (ADR-085; formerly `meta.ready`) — same
    // root-cause as `fetchWorkspaces` /
    // `fetchTree` / `fetchNodes` / `fetchLatestSession`.
    (async () => {
      try {
        const resp = await with503Retry(
          () =>
            fetch(
              withSetupTargetQuery(
                `${getGatewayUrl()}/api/agents/${selectedAgentId}/tools`,
                useLayoutStore.getState().setupTarget,
              ),
            ),
          { tag: `ToolsCards.fetchTools(${selectedAgentId})`, logger: log },
        );
        if (resp.ok && !cancelled) {
          const data = await resp.json();
          // tools — builtin tools list
          if (data.tools && Array.isArray(data.tools)) {
            setBuiltinToolsAll(data.tools as BuiltinToolEntry[]);
          }
          // mcp_servers — active MCP server names
          if (data.mcp_servers && Array.isArray(data.mcp_servers)) {
            useMcpStore.setState((s) => ({
              activeServers: { ...s.activeServers, [selectedAgentId!]: data.mcp_servers },
            }));
          }
          // mcp_servers_defs — full per-agent MCP list (catalog ∪ local)
          // with active flags; powers the per-agent toggle rows so pm /
          // agent-installed MCPs show up too.
          if (data.mcp_servers_defs && Array.isArray(data.mcp_servers_defs)) {
            setMcpServerDefs(data.mcp_servers_defs as McpServerView[]);
          }
          // ADR-104: manifest-declared recommendations. The Runtime always
          // sends the key (an empty array when the package declares none);
          // the guard is for older Runtimes that omit it entirely.
          setRecommendations(
            selectedAgentId,
            Array.isArray(data.recommended)
              ? (data.recommended as McpRecommendationView[])
              : [],
          );
        }

        // ADR-069: per-tool opt-in list — separate endpoint from the
        // merged /tools view (which has no `mcp_tools` field). The backend is
        // the single source of truth: it reconciles agent_mcp_tools.json
        // against the live MCP `tools/list` at connect time, so this is the
        // complete list the frontend renders directly (name + enabled +
        // description) — plus the live connect state that explains an empty
        // one.
        await reloadMcpTools(() => cancelled);
      } catch { /* agent not ready — user can re-open tab later */ }
    })();

    return () => { cancelled = true; };
  }, [selectedAgentId, reloadToken, setupTarget]);

  // Refresh on global events (e.g. after MCP toggle)
  useEffect(() => {
    if (!selectedAgentId) return;
    const handler = async (e: Event) => {
      const ce = e as CustomEvent<{ agentId: string }>;
      if (ce.detail?.agentId !== selectedAgentId) return;
      try {
        const resp = await fetch(
          withSetupTargetQuery(
            `${getGatewayUrl()}/api/agents/${selectedAgentId}/tools`,
            useLayoutStore.getState().setupTarget,
          ),
        );
        if (!resp.ok) return;
        const data = await resp.json();
        if (data.tools && Array.isArray(data.tools)) {
          setBuiltinToolsAll(data.tools as BuiltinToolEntry[]);
        }
        if (data.mcp_servers && Array.isArray(data.mcp_servers)) {
          useMcpStore.setState((s) => ({
            activeServers: { ...s.activeServers, [selectedAgentId!]: data.mcp_servers },
          }));
        }
        if (data.mcp_servers_defs && Array.isArray(data.mcp_servers_defs)) {
          setMcpServerDefs(data.mcp_servers_defs as McpServerView[]);
        }
        setRecommendations(
          selectedAgentId,
          Array.isArray(data.recommended)
            ? (data.recommended as McpRecommendationView[])
            : [],
        );
        // ADR-069: refresh the per-tool opt-in list from its dedicated
        // endpoint (the merged /tools view has no `mcp_tools` field).
        try {
          const fresh = await reloadMcpTools();
          // After the new tool list lands, drop the per-server spinner for
          // any server whose reconcile is observably settled. The "settled"
          // condition is keyed off the server's current `activeServers`
          // membership:
          //   - on + fresh.tools has entries  → reconcile wrote tools, done
          //   - off                             → user explicitly wants it off;
          //                                       no reconcile indicator should linger
          // Servers still loading on+empty (e.g. third-party MCP still
          // connecting) keep the spinner until the next event / poll settles
          // them.
          if (fresh) {
            const liveActive = useMcpStore.getState().activeServers[selectedAgentId] ?? EMPTY_ARRAY;
            const pending = useMcpStore.getState().perServerLoading[selectedAgentId];
            if (pending) {
              for (const serverName of Object.keys(pending)) {
                if (!pending[serverName]) continue;
                const isOn = liveActive.includes(serverName);
                const hasTools = (fresh.servers[serverName] ?? []).length > 0;
                const state = fresh.status[serverName]?.state;
                // Hand off to the connecting/failed/retrying badge once the
                // Runtime has a status — do not keep the "View logs" spinner
                // forever waiting for tool rows that a hung HTTP MCP never
                // writes (EnhancedSearch-class).
                const hasRuntimeStatus =
                  state === "connecting" ||
                  state === "failed" ||
                  state === "retrying";
                if (!isOn || hasTools || hasRuntimeStatus) {
                  clearServerLoading(selectedAgentId, serverName);
                }
              }
            }
          }
        } catch { /* ignore */ }
      } catch { /* ignore */ }
    };
    window.addEventListener('acowork:refresh-agent-config', handler);
    return () => window.removeEventListener('acowork:refresh-agent-config', handler);
  }, [selectedAgentId]);

  // ── ADR-029: Builtin tools helpers ─────────────────────────────────

  /** Toggle a builtin tool enabled/disabled and PUT to Gateway */
  const toggleBuiltinTool = async (toolName: string) => {
    if (!selectedAgentId) return;
    if (builtinToolsAll.some((e) => e.name === toolName && e.protected)) return;
    const next = builtinToolsAll.map((entry) =>
      entry.name === toolName ? { ...entry, enabled: !entry.enabled } : entry
    );
    setBuiltinToolsAll(next);
    setBuiltinSaving(true);
    try {
      // Always keep protected tools in the enabled set — Runtime would force
      // them on anyway; sending them avoids a flicker if the response is slow.
      const enabledNames = next
        .filter((e) => e.enabled || e.protected)
        .map((e) => e.name);
      // ADR-040 follow-up: `builtin_tools` moved off `/config` (where
      // it conflated model knobs with tool state) onto its own route.
      // The Gateway has no special-case logic here — it transparently
      // reverse-proxies the path to the Runtime, so the desktop just
      // hits the matched endpoint.
      await fetch(
        withSetupTargetQuery(
          `${getGatewayUrl()}/api/agents/${selectedAgentId}/builtin-tools`,
          setupTarget,
        ),
        {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ builtin_tools: enabledNames }),
        },
      );
    } catch {
      // silently ignore network errors; optimistic update is OK
    } finally {
      setBuiltinSaving(false);
    }
  };

  // ── ADR-069: MCP tool helpers ──────────────────────────────────────

  /**
   * PUT the current `mcpToolsConfig` to the Runtime. The whole map is
   * sent as the request body — the backend's `put_mcp_tools` persists
   * it verbatim to `agent_mcp_tools.json` (no server-side merge; the
   * desktop's list is authoritative). Wire shape is identical to the
   * GET response — three-way identity between the on-disk file, the
   * HTTP body, and the desktop render (ADR-069).
   */
  const saveMcpToolsConfig = async (
    next: Record<string, AgentMcpToolItem[]>,
  ) => {
    if (!selectedAgentId) return;
    setMcpToolsSaving(true);
    try {
      // The write lives in `lib/toolInventory.ts` — the one place that owns the
      // agent-layer writes, so this card and the Chat `+` menu cannot drift.
      await setAgentMcpTools(selectedAgentId, next, setupTarget);
    } catch {
      // The optimistic flip in `toggleMcpTool` is a lie when the write did not
      // land: re-read the Runtime's list so the switch snaps back to what is
      // actually in `agent_mcp_tools.json` instead of showing a setting that
      // only exists in this component's state.
      await reloadMcpTools();
    } finally {
      setMcpToolsSaving(false);
    }
  };

  /**
   * Toggle a single tool's `enabled` flag for a server. The backend
   * provides the complete per-server list (name + enabled +
   * description) via GET /mcp-tools, so the toggle is a pure local
   * flip: find the row, invert `enabled`, PUT the whole map. No
   * defaults, no hardcoded tool lists — the frontend just reflects
   * back what the backend gave it (ADR-069).
   */
  const toggleMcpTool = (serverName: string, toolName: string) => {
    const rows = mcpToolsConfig[serverName];
    if (!rows) return;
    const nextRows = rows.map((row) =>
      row.name === toolName ? { ...row, enabled: !row.enabled } : row
    );
    const next = { ...mcpToolsConfig, [serverName]: nextRows };
    setMcpToolsConfig(next);
    saveMcpToolsConfig(next);
  };

  /**
   * Retry one server's connect.
   *
   * `POST /mcp-reconnect` only signals the Runtime's MCP config watcher — the
   * reconnect itself runs in the background on the same connect+reconcile pass
   * a config change takes. So the answer is read back rather than assumed:
   * poll `/mcp-tools` until the server reports a settled state (its tool rows
   * are back, it failed again, or it left `server_status`), then stop.
   *
   * The whole pass reconnects every active server — the Runtime rebuilds its
   * tool index on connect, so a single server cannot be swapped in without
   * leaving the index describing a dead client. That is the Runtime's call,
   * not something to paper over here.
   *
   * ponytail: 500ms × 20 = 10s ceiling, not an event stream — the Runtime has
   * no per-server push today. Past the ceiling the retry button simply stays
   * on screen; a slow server costs one more click, never a stuck spinner.
   */
  const retryMcpServer = async (serverName: string) => {
    if (!selectedAgentId) return;
    const agentId = selectedAgentId;
    setMcpRetrying((s) => ({ ...s, [serverName]: true }));
    try {
      const resp = await fetch(
        `${getGatewayUrl()}/api/agents/${agentId}/mcp-reconnect`,
        { method: "POST" },
      );
      if (!resp.ok) {
        const err = await resp.json().catch(() => ({ error: `HTTP ${resp.status}` }));
        throw new Error(err.error || `HTTP ${resp.status}`);
      }
      const startedAt = Date.now();
      for (let attempt = 0; attempt < 20; attempt++) {
        const payload = await reloadMcpTools();
        // The watcher is woken by the same POST that returned, so the first
        // reads can still carry the *previous* outcome — an early "settled"
        // is not trusted until the pass has had a round-trip to start.
        if (payload && Date.now() - startedAt > 1500 && mcpSettled(payload, serverName)) {
          return;
        }
        await new Promise((resolve) => window.setTimeout(resolve, 500));
      }
      log.warn("retryMcpServer: server still connecting after 10s", { agentId, serverName });
    } catch (e: unknown) {
      const message = e instanceof Error ? e.message : String(e);
      useMcpStore.setState({ error: message });
    } finally {
      setMcpRetrying((s) => ({ ...s, [serverName]: false }));
    }
  };

  // No agent → nothing to configure. The host panel (Setup) already renders
  // its own "no agent selected" empty state, so this is not a placeholder:
  // rendering nothing keeps the host column from showing a second, centered
  // copy of the same message.
  if (!selectedAgentId) return null;

  return (
    <>
      <div style={{ display: section === "builtinTools" ? undefined : "none" }}>
      <SettingsSection
        title={t("agentSetup.builtinTools", { count: builtinToolsAll.length })}
      >
        {builtinToolsAll.length === 0 ? (
          <SettingsBlock>
            <EmptyState message={t("agentSetup.noBuiltinTools")} />
          </SettingsBlock>
        ) : (
          // Rows are single-line (name + switch) — `SettingsRow` already gives a
          // no-description row the tight `py-2`, which puts it at 36px, the
          // same height as the MCP server rows below (ExpandableRow
          // `min-h-[36px]`). Nothing hidden, nothing to scroll.
          builtinToolsAll.map((entry) => (
            <SettingsRow
              key={entry.name}
              title={entry.name}
              description={
                entry.protected ? t("agentSetup.protectedBuiltinTool") : undefined
              }
              control={
                <Switch
                  checked={entry.enabled || !!entry.protected}
                  onChange={() => toggleBuiltinTool(entry.name)}
                  disabled={builtinSaving || !selectedAgentId || !!entry.protected}
                  size="sm"
                  aria-label={entry.name}
                />
              }
            />
          ))
        )}
        <p className="px-4 pt-2 text-[length:var(--ui-text-chrome)] text-text-tertiary">
          {t("agentSetup.builtinToolsDesc")}
        </p>
      </SettingsSection>
      </div>

      {/* One page, two cards: ADR-104's recommendations keep their place above
          the server switch list — they are the same question ("which MCP
          servers may this bot use"), so a separate nav entry asked it twice. */}
      <div style={{ display: section === "mcpServers" ? undefined : "none" }}>
      <McpRecommendationGroup
        agentId={selectedAgentId}
        recommendations={recommendations}
        onReload={reloadTools}
      />
      <SettingsSection
        title={t("agentSetup.mcpServers", { count: mcpServerDefs.length })}
      >
        {mcpServerDefs.length === 0 ? (
          <SettingsBlock>
            <EmptyState message={t("agentSetup.noMcpInCatalog")} />
          </SettingsBlock>
        ) : (
          <SettingsBlock className="!px-0 !py-0">
            {/* The hairline plus a gap: the server rows are two lines tall,
                so they need air between them or the list reads as a wall. */}
            <ListBox variant="plain" className="gap-y-1">
              {mcpServerDefs.map((server) => {
                const isChecked = activeServers.includes(server.name);
                const tools: AgentMcpToolItem[] = mcpToolsConfig[server.name] ?? [];
                return (
                  <McpServerCard
                    key={server.name}
                    server={server}
                    displayName={displayNameByName.get(server.name)}
                    isChecked={isChecked}
                    tools={tools}
                    loading={!!perServerLoading[server.name]}
                    onToggleTool={(tool) => toggleMcpTool(server.name, tool)}
                    onToggleServer={() =>
                      selectedAgentId && toggleServer(selectedAgentId, server.name)
                    }
                    switchDisabled={activationLoading || !selectedAgentId}
                    toolSwitchDisabled={mcpToolsSaving || !selectedAgentId}
                    ensure={
                      selectedAgentId
                        ? ensureStatus[mcpEnsureKey(selectedAgentId, server.name)]
                        : undefined
                    }
                    status={mcpServerStatus[server.name]}
                    retrying={!!mcpRetrying[server.name]}
                    onRetry={() => void retryMcpServer(server.name)}
                  />
                );
              })}
              {unavailableServers.length > 0 && (
                <div className="flex items-start gap-2 border-t border-border-divider px-4 py-1.5">
                  <span className="flex-1 break-words text-[length:var(--ui-text-chrome)] text-text-tertiary">
                    {t("agentSetup.mcpUnavailable", {
                      names: unavailableServers.join(", "),
                    })}
                  </span>
                  <button
                    type="button"
                    className="shrink-0 text-[length:var(--ui-text-chrome)] underline hover:no-underline"
                    onClick={() => {
                      if (!selectedAgentId) return;
                      void setActiveServers(
                        selectedAgentId,
                        activeServers.filter(
                          (name) => !unavailableServers.includes(name),
                        ),
                      );
                    }}
                  >
                    {t("agentSetup.mcpUnavailableWithdraw")}
                  </button>
                </div>
              )}
            </ListBox>
          </SettingsBlock>
        )}
      </SettingsSection>
      <p className="-mt-4 mb-2 px-0.5 text-[length:var(--ui-text-chrome)] text-text-tertiary">
        {t("agentSetup.mcpToggleDesc")}
      </p>
      {/* Surface MCP PUT errors that the store would otherwise swallow. */}
      {mcpError && (
        <div
          role="alert"
          className="mb-[22px] flex items-start gap-1.5 rounded-[14px] border border-[var(--color-destructive)]/30 bg-[var(--color-destructive)]/10 px-3 py-2 text-[length:var(--ui-text-chrome)] text-[var(--color-destructive)] dark:border-[var(--color-destructive)]/40 dark:bg-[var(--color-destructive)]/15"
        >
          <span className="flex-1 break-words">
            {t("agentSetup.mcpToggleError", { error: mcpError })}
          </span>
          <button
            type="button"
            onClick={() => useMcpStore.setState({ error: null })}
            className="shrink-0 underline hover:no-underline"
            aria-label="Dismiss error"
          >
            ×
          </button>
        </div>
      )}
      </div>
    </>
  );
}
