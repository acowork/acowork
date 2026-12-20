/**
 * ADR-135 D12 U3: read-only child transcript — no composer, no user insert.
 */

import { useEffect, useState } from "react";
import {
  fetchSubagentMessages,
  useSubagentCapsuleStore,
  NO_CAPSULES_BY_PARENT,
  type SubagentCapsule,
} from "../../stores/subagentCapsuleStore";
import { useChatStore } from "../../stores/chatStore";
import { OverlayScrollbar } from "../common/OverlayScrollbar";

type Props = {
  agentId: string;
};

type Row = {
  id?: string;
  role?: string;
  content?: string;
};

export function SubagentReadonlyView({ agentId }: Props) {
  const parentSessionId = useChatStore((s) => s.agentStates[agentId]?.activeSessionId ?? null);
  const activeKey = useSubagentCapsuleStore((s) => s.agents[agentId]?.activeKey ?? null);
  const byParent = useSubagentCapsuleStore(
    (s) => s.agents[agentId]?.byParent ?? NO_CAPSULES_BY_PARENT,
  );
  const setActive = useSubagentCapsuleStore((s) => s.setActive);

  const capsule: SubagentCapsule | null = (() => {
    if (!parentSessionId || !activeKey) return null;
    const name = activeKey.slice(parentSessionId.length + 2);
    return (byParent[parentSessionId] ?? []).find((c) => c.name === name) ?? null;
  })();

  const [rows, setRows] = useState<Row[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!capsule) {
      setRows([]);
      setError(null);
      return;
    }
    let cancelled = false;
    setLoading(true);
    setError(null);
    void (async () => {
      const page = await fetchSubagentMessages(
        agentId,
        capsule.name,
        capsule.childSessionId,
      );
      if (cancelled) return;
      setLoading(false);
      if (!page) {
        setError("Host reclaimed or session unavailable — showing last summary.");
        setRows([]);
        return;
      }
      setRows(page.messages as Row[]);
    })();
    return () => {
      cancelled = true;
    };
  }, [agentId, capsule?.name, capsule?.childSessionId]);

  if (!capsule) return null;

  return (
    <div
      className="flex h-full flex-col overflow-hidden bg-surface"
      data-testid="subagent-readonly-view"
    >
      <div className="flex items-center gap-2 border-b border-border px-4 py-2">
        <span className="text-sm font-medium text-fg">subagent:{capsule.name}</span>
        <span className="rounded bg-surface-muted px-1.5 py-0.5 text-10 uppercase text-fg-quiet">
          read-only
        </span>
        <button
          type="button"
          className="ml-auto text-xs text-accent hover:underline"
          onClick={() => setActive(agentId, null)}
        >
          Back to parent
        </button>
      </div>
      <OverlayScrollbar
        fill="flex"
        containerClassName="min-h-0 flex-1"
        className="px-4 py-3 space-y-3"
      >
        {loading && <p className="text-sm text-fg-quiet">Loading…</p>}
        {error && (
          <div className="rounded border border-border bg-surface-muted p-3 text-sm text-fg-quiet">
            <p>{error}</p>
            {capsule.summary ? (
              <pre className="mt-2 whitespace-pre-wrap text-fg">{capsule.summary}</pre>
            ) : null}
          </div>
        )}
        {!loading &&
          !error &&
          rows.map((r, i) => (
            <div
              key={r.id ?? i}
              className="rounded border border-border/50 bg-surface-muted/30 px-3 py-2"
            >
              <div className="mb-1 text-10 uppercase tracking-wide text-fg-quiet">
                {r.role ?? "message"}
              </div>
              <div className="whitespace-pre-wrap text-sm text-fg">{r.content ?? ""}</div>
            </div>
          ))}
        {!loading && !error && rows.length === 0 && (
          <p className="text-sm text-fg-quiet">No messages yet.</p>
        )}
      </OverlayScrollbar>
      {/* D12 U3: no composer */}
    </div>
  );
}

/** True when ChatPanel should show the read-only child view instead of parent transcript. */
export function useSubagentReadonlyActive(agentId: string): boolean {
  const parentSessionId = useChatStore((s) => s.agentStates[agentId]?.activeSessionId ?? null);
  const activeKey = useSubagentCapsuleStore((s) => s.agents[agentId]?.activeKey ?? null);
  if (!parentSessionId || !activeKey) return false;
  return activeKey.startsWith(`${parentSessionId}::`);
}
