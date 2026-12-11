/**
 * `chatListAdapter` — the slice contract (why there are slices at all).
 *
 * The store used to publish ONE `AdapterSnapshot` per upstream notification. Any
 * write anywhere in a session — a `/turns` probe learning one turn, a cursor
 * bookkeeping field, a delivery flag — produced a fresh snapshot, which meant a
 * fresh `blocks` array: the whole row window re-folded and every mounted row
 * re-rendered. A surface that reacted to "the snapshot changed" by writing again
 * (the turn rail's probe) then fed itself at the speed of an HTTP round trip.
 *
 * The contract pinned here is the middleware's half of the fix:
 *
 *   1. an intervening slice keeps its identity — the transcript slice is
 *      untouched by a ledger/cursor/flag write, and the fold does not re-run;
 *   2. a real transcript change publishes a new slice and folds ONCE;
 *   3. the actions object is per SESSION, not per tick, so it may be used as a
 *      dependency without depending on change;
 *   4. `newestUserRowId` is the edge a surface triggers on for "an exchange just
 *      opened" — a fact about the data, not about the rendered fold.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("./messageFolder", async (importActual) => {
  const actual = await importActual<typeof import("./messageFolder")>();
  return { ...actual, foldMessages: vi.fn(actual.foldMessages) };
});

const { useChatStore } = await import("../../stores/chatStore");
const { useChatAdapterStore } = await import("./chatAdapterStore");
const { foldMessages } = await import("./messageFolder");
const { EMPTY_LEDGER, applyTurnsPage } = await import("./turnLedger");
const { __adapterStoreFor, __releaseAdapterStore, __createAdapterStoreForTest } =
  await import("./chatListAdapter");
const { turnsPageOf } = await import("./turnLedger");

import type { ChatMessage } from "../../lib/types";

const AGENT = "com.test.Agent";
const SESSION = "sess-slices";

const msg = (
  id: string,
  timestamp: number,
  type: ChatMessage["type"] = "user",
  content = id,
): ChatMessage => ({ id, type, content, timestamp });

function clearAllState() {
  useChatStore.setState((s) => ({ ...s, agentStates: {} }));
  useChatAdapterStore.setState({ sessions: {} });
  __releaseAdapterStore(AGENT, SESSION);
}

function seed(messages: ChatMessage[], extra: Record<string, unknown> = {}) {
  useChatStore.setState((s) => ({
    ...s,
    agentStates: {
      ...s.agentStates,
      [AGENT]: {
        ...(s.agentStates[AGENT] ?? {}),
        activeSessionId: SESSION,
        sessionStates: {
          ...(s.agentStates[AGENT]?.sessionStates ?? {}),
          [SESSION]: {
            ...(s.agentStates[AGENT]?.sessionStates?.[SESSION] ?? {}),
            messages,
            messageOffset: 0,
            messageLimit: messages.length,
            messageTotal: messages.length,
            ...extra,
          },
        },
      } as never,
    },
  }));
}

/** Apply a patch to the CURRENT session state, exactly as a store action would
 *  (`updateSessionState` writes a new session-state object). */
function patchSession(patch: Record<string, unknown>) {
  useChatStore.setState((s) => {
    const cur = s.agentStates[AGENT]!.sessionStates[SESSION]!;
    return {
      ...s,
      agentStates: {
        ...s.agentStates,
        [AGENT]: {
          ...s.agentStates[AGENT]!,
          sessionStates: { ...s.agentStates[AGENT]!.sessionStates, [SESSION]: { ...cur, ...patch } },
        },
      } as never,
    };
  });
}

function store() {
  const s = __adapterStoreFor(AGENT, SESSION) ?? __createAdapterStoreForTest(AGENT, SESSION);
  if (!s) throw new Error("adapter store missing");
  return s;
}

describe("chatListAdapter slices", () => {
  beforeEach(() => {
    clearAllState();
    vi.mocked(foldMessages).mockClear();
  });

  afterEach(() => {
    clearAllState();
  });

  it("keeps the transcript slice — and the fold — through a ledger-only write", () => {
    seed([msg("u1", 100), msg("a1", 200, "assistant")]);
    const s = store();
    const before = s.getTranscript();
    const foldsBefore = vi.mocked(foldMessages).mock.calls.length;

    // What a `/turns` probe that actually learned a turn writes.
    const ledger = applyTurnsPage(
      EMPTY_LEDGER,
      turnsPageOf({
        turn_total: 1,
        message_total: 2,
        turns: [
          {
            turn_index: 0,
            turn_key: "u1",
            start: 0,
            end: 2,
            message_count: 2,
            complete: true,
          },
        ],
      }),
    );
    patchSession({ turnLedger: ledger });

    // Same slice object: no row re-render, no effect keyed on rows re-fires.
    expect(s.getTranscript()).toBe(before);
    expect(vi.mocked(foldMessages).mock.calls.length).toBe(foldsBefore);
    // …and the rail DID learn it, in its own slice.
    expect(s.getRail().turnLedger).toBe(ledger);
    // The aggregate view is a new object (it carries the ledger) but reuses the
    // very same rows.
    const agg = s.getSnapshot();
    expect(agg.turnLedger).toBe(ledger);
    expect(agg.blocks).toBe(before.blocks);
  });

  it("keeps the transcript slice through a cursor/flag-only write", () => {
    seed([msg("u1", 100)]);
    const s = store();
    const before = s.getTranscript();
    const foldsBefore = vi.mocked(foldMessages).mock.calls.length;

    patchSession({ isLoadingMore: true, messageOffset: 0, messageLimit: 1, messageTotal: 40 });

    // `isLoading` / `hasNewer` changed, so the slice IS republished — but the
    // rows were not re-folded: the fold memo is keyed on the row array.
    const after = s.getTranscript();
    expect(after.isLoading).toBe(true);
    expect(after.hasNewer).toBe(true);
    expect(after.blocks).toBe(before.blocks);
    expect(vi.mocked(foldMessages).mock.calls.length).toBe(foldsBefore);
  });

  it("refolds exactly once when the row window really changes", () => {
    seed([msg("u1", 100)]);
    const s = store();
    const before = s.getTranscript();
    const foldsBefore = vi.mocked(foldMessages).mock.calls.length;

    patchSession({ messages: [msg("u1", 100), msg("u2", 300)] });

    const after = s.getTranscript();
    expect(after).not.toBe(before);
    expect(after.blocks).not.toBe(before.blocks);
    expect(vi.mocked(foldMessages).mock.calls.length).toBe(foldsBefore + 1);
    expect(after.newestUserRowId).toBe("u2");
  });

  it("exposes the actions object as a per-session constant", () => {
    seed([msg("u1", 100)]);
    const s = store();
    const actions = s.actions;
    patchSession({ messages: [msg("u1", 100), msg("a1", 200, "assistant")] });
    patchSession({ isLoadingMore: true });
    // Same object across every tick: `[actions]` means "this session".
    expect(s.actions).toBe(actions);
    expect(actions.loadPrevPage).toBe(s.loadPrevPage);
  });

  it("moves `newestUserRowId` on a send and holds it while the agent answers", () => {
    seed([msg("u1", 100), msg("a1", 200, "assistant")]);
    const s = store();
    expect(s.getTranscript().newestUserRowId).toBe("u1");

    // The optimistic row `chatStore.sendMessage` writes before the HTTP round
    // trip — this is the exact edge the rail probe triggers on.
    patchSession({
      messages: [msg("u1", 100), msg("a1", 200, "assistant"), msg("u2", 300)],
    });
    expect(s.getTranscript().newestUserRowId).toBe("u2");

    // The agent's answer arrives (several times, as explore rows stream in):
    // the human row is still the newest one, so the edge fires ONCE per
    // exchange, not once per row.
    patchSession({
      messages: [
        msg("u1", 100),
        msg("a1", 200, "assistant"),
        msg("u2", 300),
        msg("t1", 400, "tool_call"),
      ],
    });
    expect(s.getTranscript().newestUserRowId).toBe("u2");
  });
});
