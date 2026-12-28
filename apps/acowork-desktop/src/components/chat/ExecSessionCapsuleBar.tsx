/**
 * ADR-135 §9.10 R2 #7: the chat surface's row of execute-session capsules.
 *
 * One capsule per opened execute session. The active one is highlighted and
 * draws its ChildSessionView below; clicking it again clears the foreground
 * and returns to the chat transcript. The X removes that capsule from the row.
 * A back button on the left also returns to the chat list (clears foreground
 * without dropping capsules).
 *
 * Overflow matches SessionTabBar: drag-to-scroll + chevron arrows via
 * `ScrollableTabBar` — no native horizontal scrollbar.
 *
 * Capsule title = prefix of the run's final answer bubble text.
 */

import { useMemo, useRef } from "react";
import { ArrowLeft, X } from "lucide-react";
import { cn } from "../../lib/utils";
import {
  useSubagentCapsuleStore,
  type AgentExecCapsule,
} from "../../stores/subagentCapsuleStore";
import { useTranslation } from "../../i18n/useTranslation";
import {
  ScrollableTabBar,
  type ScrollableTabBarHandle,
} from "../common/ScrollableTabBar";

type Props = {
  /** One agent (the 1:1 chat surface), or several (a group chat's members —
   *  every member's opened execute sessions share this one row). */
  agentId: string | string[];
};

/** One capsule plus the bucket it came from — the group row mixes members. */
type Row = AgentExecCapsule & { agentId: string };

function shortLabel(c: AgentExecCapsule): string {
  const fromLabel = c.label?.trim().replace(/\s+/g, " ");
  if (fromLabel) {
    return fromLabel.length > 28 ? `${fromLabel.slice(0, 28)}…` : fromLabel;
  }
  const id = c.sessionId;
  return id.length > 10 ? `${id.slice(0, 8)}…` : id;
}

export function ExecSessionCapsuleBar({ agentId }: Props) {
  const { t } = useTranslation();
  const scrollableRef = useRef<ScrollableTabBarHandle>(null);
  const agents = useSubagentCapsuleStore((s) => s.agents);
  const setActive = useSubagentCapsuleStore((s) => s.setActiveAgentSession);
  const closeSession = useSubagentCapsuleStore((s) => s.closeAgentSession);

  const scopes = Array.isArray(agentId) ? agentId : [agentId];
  // Folded from the store record rather than one selector per bucket: a
  // selector that builds a fresh array is a fresh snapshot every check.
  const { rows, active } = useMemo(() => {
    const rows: Row[] = [];
    let active: Row | null = null;
    for (const id of scopes) {
      const state = agents[id];
      if (!state) continue;
      for (const c of state.agentSessions) {
        const row = { ...c, agentId: id };
        rows.push(row);
        if (state.activeAgentSessionId === c.sessionId) active = row;
      }
    }
    return { rows, active };
  }, [agents, scopes]);

  if (rows.length === 0) return null;

  return (
    <div
      className="flex select-none items-center gap-1 border-b border-border-divider bg-chat-body px-2 py-1.5"
      data-testid="exec-session-capsule-bar"
    >
      {/* Back to chat list — solid chip + ArrowLeft so it does not read as
          the ScrollableTabBar's overflow ChevronLeft. */}
      <button
        type="button"
        className={cn(
          "flex h-6 shrink-0 items-center gap-0.5 rounded-md border border-border-outer bg-surface px-1.5 text-text-tertiary transition-colors",
          "hover:border-accent/40 hover:bg-[var(--color-accent)]/10 hover:text-text-secondary",
          "disabled:cursor-default disabled:opacity-40 disabled:hover:border-border-outer disabled:hover:bg-surface disabled:hover:text-text-tertiary",
        )}
        onClick={() => active && setActive(active.agentId, null)}
        disabled={!active}
        aria-label={t("subagent.backToParent")}
        data-testid="exec-session-back"
        title={t("subagent.backToParent")}
      >
        <ArrowLeft size={12} strokeWidth={2.25} />
      </button>

      <ScrollableTabBar
        ref={scrollableRef}
        activeItemSelector={
          active
            ? `[data-exec-session-id="${active.sessionId}"]`
            : undefined
        }
        activeItemId={active?.sessionId}
      >
        {rows.map((c) => {
          const isActive = active === c;
          return (
            <button
              key={`${c.agentId}::${c.sessionId}`}
              type="button"
              data-exec-session-id={c.sessionId}
              className={cn(
                "group relative flex max-w-[14rem] items-center gap-1 rounded-full border px-2.5 py-0.5 text-xs transition-colors",
                // Active = solid accent capsule (same grammar as
                // DIALOG_PRIMARY_BTN), not an outlined/ghost wash.
                isActive
                  ? "border-transparent bg-accent-strong font-medium text-white"
                  : "border-border-outer bg-surface text-text-tertiary hover:border-accent/40 hover:text-text-secondary",
              )}
              onClick={() => {
                // Ignore clicks that finished a drag-scroll gesture.
                if (scrollableRef.current?.hasMoved.current) return;
                setActive(c.agentId, isActive ? null : c.sessionId);
              }}
              title={c.label || c.sessionId}
              data-active={isActive ? "true" : "false"}
              data-testid="exec-session-capsule"
            >
              <span className="truncate">{shortLabel(c)}</span>
              <span
                role="button"
                tabIndex={0}
                className={cn(
                  "rounded-full p-0.5 opacity-70 hover:opacity-100",
                  isActive
                    ? "hover:bg-white/20"
                    : "hover:bg-danger/10 hover:text-danger",
                )}
                onClick={(e) => {
                  e.stopPropagation();
                  closeSession(c.agentId, c.sessionId);
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.stopPropagation();
                    closeSession(c.agentId, c.sessionId);
                  }
                }}
                aria-label={t("subagent.closeCapsule", {
                  name: shortLabel(c),
                })}
              >
                <X size={10} />
              </span>
            </button>
          );
        })}
      </ScrollableTabBar>
    </div>
  );
}
