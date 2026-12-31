/**
 * @deprecated Chat → Execute now jumps to the primary Session tab
 * (`setMode("exec")` + `openSession`). Execute → Worker capsules live in
 * `DelegationCapsuleBar`. This bar is unused by Chat / Group surfaces;
 * kept while `openAgentSession` store tests still cover the shape.
 *
 * Historical: ADR-135 §9.10 R2 #7 chat-surface execute-session capsule row.
 * Visual chrome now lives in `SessionCapsuleStrip` (shared with group →
 * chat Source citations).
 */

import { useMemo } from "react";
import {
  useSubagentCapsuleStore,
  type AgentExecCapsule,
} from "../../stores/subagentCapsuleStore";
import { useTranslation } from "../../i18n/useTranslation";
import { SessionCapsuleStrip } from "./SessionCapsuleStrip";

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

function rowId(c: Row): string {
  return `${c.agentId}::${c.sessionId}`;
}

export function ExecSessionCapsuleBar({ agentId }: Props) {
  const { t } = useTranslation();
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
    <SessionCapsuleStrip
      testId="exec-session-capsule-bar"
      capsuleTestId="exec-session-capsule"
      backTestId="exec-session-back"
      items={rows.map((c) => ({
        id: rowId(c),
        label: shortLabel(c),
        title: c.label || c.sessionId,
      }))}
      activeId={active ? rowId(active) : null}
      onBack={() => active && setActive(active.agentId, null)}
      onSelect={(id) => {
        const row = rows.find((c) => rowId(c) === id);
        if (!row) return;
        setActive(row.agentId, active === row ? null : row.sessionId);
      }}
      onClose={(id) => {
        const row = rows.find((c) => rowId(c) === id);
        if (!row) return;
        closeSession(row.agentId, row.sessionId);
      }}
      backLabel={t("subagent.backToParent")}
      closeLabel={(label) => t("subagent.closeCapsule", { name: label })}
    />
  );
}
