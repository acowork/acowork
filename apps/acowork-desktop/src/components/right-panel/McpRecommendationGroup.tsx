//! ADR-104 — the "recommended MCP servers" group of the tools cards
//! (hosted by the Setup panel now that the Tools rail tab is gone).
//!
//! ## Why this group exists at all
//!
//! A package can declare `[[mcp_servers]]`: "I am much better with this
//! server installed". A declaration that only sits in a file is decoration —
//! the user pays for it with a manifest they cannot act on. So the whole point
//! of the declaration is this component, and it must produce four observable
//! results, one per state:
//!
//! 1. **Visible** — the suggestion renders with the author's `why` and the
//!    tool names it would add, next to the switches it affects.
//! 2. **Actionable in one click** — `not_installed` materializes the
//!    declaration into the Gateway catalog (the Gateway owns the recipe and
//!    the `origin` string, so this is one POST, not a client-side build).
//! 3. **Changes the tool set** — `installed_inactive` activates through the
//!    same `PUT /mcp-servers` path the regular toggle uses, so there is
//!    exactly one activation mechanism in the app.
//! 4. **The gap is visible** — when a required secret is missing the server
//!    cannot start; the card says which key, and points at the one place that
//!    can fix it.
//!
//! ## Why the state comes from the server
//!
//! `state` is derived by the Runtime (`build_recommendation_views`) from
//! `agent_mcp.json` × the merged install list. The Desktop does not compute
//! it: two clients recomputing the same join would eventually disagree, and
//! the user would see "install" for something already installed.
//!
//! The one thing the Desktop *does* own is the in-flight state of its own
//! click (`installing` / `activating` / `failed`). Those are not lifecycle
//! states — they are process state and must not be persisted, or a crash
//! would leave a permanent "installing" row (same reasoning as ADR-091 §5.8).
//!
//! ## Why the card is never open by default
//!
//! The group sits in the Setup panel's single scrolling column, between the
//! Builtin Tools card and the MCP switch list. Expanding it on its own steals
//! most of the viewport from the cards the user actually came for — the exact
//! "recommendation group becoming noise" risk ADR-104 §8 names. So the card
//! always starts collapsed; the header carries a red dot while something is
//! still unhandled (`hasUnhandledRecommendation`), which is the reminder
//! without the takeover. The dot disappears once every row is `active` or
//! `dismissed`.
//!
//! Chrome matches Settings clean-style (`SettingsSection` + `SettingsRow`):
//! soft rounded body, title/control rows — not ListBox ExpandableRow inset cards.

import { useCallback, useMemo, useState } from "react";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  Download,
  Loader2,
  Play,
  RotateCcw,
} from "lucide-react";
import { EmptyState } from "../common/list";
import { SettingsBlock, SettingsRow } from "../settings/SettingsSection";
import {
  DIALOG_GHOST_BTN_CLASS,
  DIALOG_PRIMARY_BTN_CLASS,
} from "../../lib/dialogChrome";
import { useTranslation } from "../../i18n/useTranslation";
import { useMcpStore } from "../../stores/mcpStore";
import { useLayoutStore } from "../../stores/layoutStore";
import { materializeDeclaration } from "../../lib/mcpPresets";
import { hasUnhandledRecommendation } from "../../lib/mcpRecommendations";
import { log } from "../../lib/logger";
import { cn } from "../../lib/utils";
import type { McpRecommendationView } from "../../lib/types";

/** Per-row transient state owned by this component (never persisted). */
type RowPhase = "idle" | "installing" | "activating" | "failed";

interface Props {
  agentId: string;
  recommendations: McpRecommendationView[];
  /** Re-fetch the merged tools view so `state` comes back authoritative. */
  onReload: () => void;
}

/**
 * Tools-panel group listing the package's MCP recommendations.
 *
 * Renders nothing when the package declares none — an empty "recommended"
 * card would be noise on every ordinary agent.
 *
 * ## Why a gate component with no hooks, plus a real card inside
 *
 * The card's initial expand state is a property of the *data* (see
 * `RecommendationCard`), and the data arrives asynchronously: the host starts
 * from an empty list and fills it when `/tools` answers. A `useState`
 * initializer on a component that mounts alongside that fetch would run on the
 * empty array and decide wrongly — either a collapsed card that stays
 * collapsed, or an expanded card that pops open one frame later.
 *
 * Mounting the card only once a list exists removes the whole race: this gate
 * owns no state, so the card's first render already carries real rows. The host
 * additionally scopes the list to the agent it was fetched for, so a
 * recommendation-heavy agent cannot decide the default for the next agent while
 * that agent's own list is still loading.
 */
export function McpRecommendationGroup({ agentId, recommendations, onReload }: Props) {
  if (recommendations.length === 0) return null;
  return (
    <RecommendationCard
      agentId={agentId}
      recommendations={recommendations}
      onReload={onReload}
    />
  );
}

/**
 * The card itself — header, rows, ignored disclosure and per-row in-flight
 * state.
 *
 * ## Default state (ADR-104 §8, "the recommendation group becoming noise")
 *
 * Always collapsed. While some suggestion still needs a decision
 * (`not_installed` / `installed_inactive`, see `hasUnhandledRecommendation`)
 * the header shows a red dot; a collapsed card plus a dot is a nudge, an
 * auto-expanded card is a takeover of the panel's scroll column.
 *
 * The dot is derived on every render (unlike `open`, which is the user's own
 * state): acting on the last pending row reloads the list, and the dot must go
 * out with it.
 */
function RecommendationCard({ agentId, recommendations, onReload }: Props) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [showDismissed, setShowDismissed] = useState(false);
  const [phases, setPhases] = useState<Record<string, RowPhase>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const toggleServer = useMcpStore((s) => s.toggleServer);
  const putRecommendation = useMcpStore((s) => s.putRecommendation);

  const visible = useMemo(
    () => recommendations.filter((r) => r.state !== "dismissed"),
    [recommendations],
  );
  const dismissed = useMemo(
    () => recommendations.filter((r) => r.state === "dismissed"),
    [recommendations],
  );

  const setPhase = useCallback((key: string, phase: RowPhase, error?: string) => {
    setPhases((prev) => ({ ...prev, [key]: phase }));
    setErrors((prev) => {
      if (phase === "failed" && error) return { ...prev, [key]: error };
      if (!(key in prev)) return prev;
      const next = { ...prev };
      delete next[key];
      return next;
    });
  }, []);

  const install = useCallback(
    async (rec: McpRecommendationView) => {
      setPhase(rec.key, "installing");
      try {
        await materializeDeclaration(declarationBodyFor(rec, agentId));
        await useMcpStore.getState().loadCatalog();
        onReload();
        setPhase(rec.key, "idle");
      } catch (e: unknown) {
        const message = e instanceof Error ? e.message : String(e);
        log.warn("install recommended MCP failed", { key: rec.key, message });
        setPhase(rec.key, "failed", message);
      }
    },
    [agentId, onReload, setPhase],
  );

  const activate = useCallback(
    async (rec: McpRecommendationView) => {
      setPhase(rec.key, "activating");
      try {
        await toggleServer(agentId, rec.key);
        onReload();
        setPhase(rec.key, "idle");
      } catch (e: unknown) {
        const message = e instanceof Error ? e.message : String(e);
        setPhase(rec.key, "failed", message);
      }
    },
    [agentId, onReload, setPhase, toggleServer],
  );

  const setDismissed = useCallback(
    async (rec: McpRecommendationView, dismissedFlag: boolean) => {
      try {
        await putRecommendation(agentId, rec.key, dismissedFlag);
        onReload();
      } catch (e: unknown) {
        const message = e instanceof Error ? e.message : String(e);
        setPhase(rec.key, "failed", message);
      }
    },
    [agentId, onReload, putRecommendation, setPhase],
  );

  const pending = visible.filter((r) => r.state === "not_installed").length;
  const needsAttention = hasUnhandledRecommendation(recommendations);
  const title = t("agentSetup.mcpRecommended", { count: recommendations.length });

  return (
    <div className="mb-[22px]">
      {/* Collapsible section header — same type scale as SettingsSection titles. */}
      <button
        type="button"
        aria-expanded={open}
        aria-label={title}
        onClick={() => setOpen((v) => !v)}
        className="mb-2 flex w-full items-center gap-1 rounded px-0.5 text-left transition-colors hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
      >
        <span className="min-w-0 truncate text-[length:var(--ui-text-size)] font-semibold text-text-tertiary">
          {title}
        </span>
        {open ? (
          <ChevronDown className="h-3.5 w-3.5 shrink-0 text-text-tertiary" aria-hidden />
        ) : (
          <ChevronRight className="h-3.5 w-3.5 shrink-0 text-text-tertiary" aria-hidden />
        )}
        {needsAttention ? (
          <span
            aria-hidden
            data-testid="mcp-recommendation-dot"
            className="ml-auto h-1.5 w-1.5 shrink-0 rounded-full bg-[var(--color-destructive)]"
          />
        ) : null}
      </button>

      {open ? (
        <div className="overflow-hidden rounded-[14px] bg-black/[0.04] py-1 dark:bg-white/[0.07]">
          {visible.length === 0 ? (
            <SettingsBlock>
              <EmptyState message={t("agentSetup.mcpRecommendedAllHandled")} />
            </SettingsBlock>
          ) : (
            visible.map((rec) => (
              <RecommendationRow
                key={rec.key}
                rec={rec}
                phase={phases[rec.key] ?? "idle"}
                error={errors[rec.key]}
                onInstall={() => void install(rec)}
                onActivate={() => void activate(rec)}
                onDismiss={() => void setDismissed(rec, true)}
              />
            ))
          )}

          {dismissed.length > 0 && (
            <>
              <SettingsBlock>
                <button
                  type="button"
                  onClick={() => setShowDismissed((v) => !v)}
                  className="text-[length:var(--ui-text-chrome)] text-text-tertiary hover:text-text-secondary"
                >
                  {showDismissed
                    ? t("agentSetup.mcpRecommendedHideIgnored", { count: dismissed.length })
                    : t("agentSetup.mcpRecommendedShowIgnored", { count: dismissed.length })}
                </button>
              </SettingsBlock>
              {showDismissed &&
                dismissed.map((rec) => (
                  <RecommendationRow
                    key={rec.key}
                    rec={rec}
                    phase={phases[rec.key] ?? "idle"}
                    error={errors[rec.key]}
                    onRestore={() => void setDismissed(rec, false)}
                  />
                ))}
            </>
          )}
        </div>
      ) : null}

      <p className="mt-1 px-0.5 text-[length:var(--ui-text-chrome)] text-text-tertiary">
        {pending > 0
          ? t("agentSetup.mcpRecommendedDescPending", { count: pending })
          : t("agentSetup.mcpRecommendedDesc")}
      </p>
    </div>
  );
}

/** Body of `POST /api/mcp-catalog/from-declaration` for one declaration. */
function declarationBodyFor(rec: McpRecommendationView, agentId: string) {
  if (rec.source === "inline") {
    return {
      key: rec.key,
      inline: {
        transport: rec.transport ?? "http",
        url: rec.url,
        required_secrets: rec.required_secrets,
      },
      agent_id: agentId,
    };
  }
  return { key: rec.key, preset_id: rec.preset ?? rec.key, agent_id: agentId };
}

interface RowProps {
  rec: McpRecommendationView;
  phase: RowPhase;
  error?: string;
  onInstall?: () => void;
  onActivate?: () => void;
  onDismiss?: () => void;
  onRestore?: () => void;
}

/**
 * One recommendation as a SettingsRow: title + action on one line,
 * why / tools / secrets as full-width description underneath.
 */
function RecommendationRow({
  rec,
  phase,
  error,
  onInstall,
  onActivate,
  onDismiss,
  onRestore,
}: RowProps) {
  const { t } = useTranslation();
  const busy = phase === "installing" || phase === "activating";
  const hosted = rec.source === "hosted";

  const primary = (() => {
    if (busy) {
      return (
        <span className="inline-flex shrink-0 items-center gap-1 text-[length:var(--ui-text-chrome)] text-text-tertiary">
          <Loader2 className="h-3.5 w-3.5 animate-spin" />
          {phase === "installing"
            ? t("agentSetup.mcpRecommendInstalling")
            : t("agentSetup.mcpRecommendActivating")}
        </span>
      );
    }
    switch (rec.state) {
      case "not_installed":
        return hosted ? null : (
          <button
            type="button"
            onClick={onInstall}
            className={cn(DIALOG_PRIMARY_BTN_CLASS, "inline-flex items-center gap-1")}
          >
            <Download className="h-3.5 w-3.5" />
            {t("agentSetup.mcpRecommendInstall")}
          </button>
        );
      case "installed_inactive":
        return (
          <button
            type="button"
            onClick={onActivate}
            className={cn(DIALOG_PRIMARY_BTN_CLASS, "inline-flex items-center gap-1")}
          >
            <Play className="h-3.5 w-3.5" />
            {t("agentSetup.mcpRecommendActivate")}
          </button>
        );
      case "active":
        return (
          <span className="inline-flex shrink-0 items-center gap-1 text-[length:var(--ui-text-chrome)] text-text-tertiary">
            <Check className="h-3.5 w-3.5 text-[var(--color-ok)]" />
            {t("agentSetup.mcpRecommendInUse")}
          </span>
        );
      case "dismissed":
        return (
          <button
            type="button"
            onClick={onRestore}
            className={cn(DIALOG_GHOST_BTN_CLASS, "inline-flex items-center gap-1")}
          >
            <RotateCcw className="h-3.5 w-3.5" />
            {t("agentSetup.mcpRecommendRestore")}
          </button>
        );
    }
  })();

  const description = (
    <div className="space-y-1" data-testid={`mcp-recommendation-${rec.key}`}>
      <p className="text-[length:var(--ui-text-chrome)] text-text-tertiary">
        <span className="text-text-secondary">{rec.source}</span>
        {rec.required ? (
          <>
            {" · "}
            <span>{t("agentSetup.mcpRecommendRequired")}</span>
          </>
        ) : null}
      </p>
      {rec.why ? <p>{rec.why}</p> : null}
      {rec.tools.length > 0 ? (
        <p>{t("agentSetup.mcpRecommendTools", { tools: rec.tools.join(", ") })}</p>
      ) : null}
      {rec.required_secrets.length > 0 ? (
        <p className="flex flex-wrap items-center gap-1 text-[var(--color-warning)]">
          <AlertTriangle className="h-3 w-3 shrink-0" />
          <span>
            {t("agentSetup.mcpRecommendNeedsSecrets", {
              secrets: rec.required_secrets.join(", "),
            })}
          </span>
          <button
            type="button"
            onClick={() => {
              useLayoutStore.getState().requestSettingsTab("mcp");
              useLayoutStore.getState().requestNavView("settings");
            }}
            className="underline underline-offset-2 hover:no-underline"
          >
            {t("agentSetup.mcpRecommendConfigure")}
          </button>
        </p>
      ) : null}
      {phase === "failed" && error ? (
        <p className="text-[var(--color-destructive)]">
          {t("agentSetup.mcpRecommendActionFailed", { error })}
        </p>
      ) : null}
    </div>
  );

  return (
    <SettingsRow
      controlGrow
      title={rec.key}
      description={description}
      control={
        <span className="flex flex-wrap items-center justify-end gap-2">
          {primary}
          {rec.state !== "dismissed" && rec.state !== "active" && onDismiss && (
            <button
              type="button"
              onClick={onDismiss}
              className="shrink-0 text-[length:var(--ui-text-chrome)] text-text-tertiary underline-offset-2 hover:underline"
            >
              {t("agentSetup.mcpRecommendIgnore")}
            </button>
          )}
        </span>
      }
    />
  );
}

export default McpRecommendationGroup;
