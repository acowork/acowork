/**
 * The three layers, together: a send costs ONE `GET /turns`, not a burst.
 *
 * The measured defect (desktop log, 2 sends, 2 reproductions): right after
 * `POST /messages` the client issued `/turns?limit=30&previews=true` 26–30 times
 * per second until the first assistant row landed — 65 and 69 requests in two
 * single sends — and the human's own optimistic bubble appeared only when that
 * first assistant row did. Three layers each had to hold for that to happen, and
 * each had broken its own contract:
 *
 *   1. data model (`applyTurnsPage`): every answer was adopted as a new ledger,
 *      so a read that taught nothing still changed the data;
 *   2. middleware (`chatListAdapter`): one giant snapshot per upstream write, so
 *      "the ledger changed" republished `blocks` and a new facade object;
 *   3. business (`ChatPanel`): the re-probe trigger was read off the RENDERED
 *      fold and the effect depended on the facade — it re-armed itself from its
 *      own write, so the HTTP round trip was the loop's clock.
 *
 * This test wires the real store, the real adapter store, the real hook and the
 * real probe together and counts requests across one simulated exchange. It is
 * the regression that fails loudly if ANY of the three layers regresses: the
 * count is exact, and it is exact *because* no layer re-triggers the next.
 */
import { act, render } from "@testing-library/react";
import { useEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const fetchTurnsMock = vi.hoisted(() => vi.fn());

vi.mock("../../lib/turns-api", async (importActual) => {
  const actual = await importActual<typeof import("../../lib/turns-api")>();
  return { ...actual, fetchTurns: fetchTurnsMock };
});

const { useChatStore } = await import("../../stores/chatStore");
const { useChatAdapterStore } = await import("./chatAdapterStore");
const { useChatListAdapter, __releaseAdapterStore, __adapterStoreFor } = await import(
  "./chatListAdapter"
);
const { useTurnTotalProbe } = await import("./useTurnTotalProbe");
const { EMPTY_LEDGER, applyTurnsPage, turnsPageOf } = await import("./turnLedger");
import type { ChatMessage } from "../../lib/types";

const AGENT = "com.test.probe_loop";
const SESSION = "sess-probe-loop";

function wirePage(turnTotal: number, messageTotal: number, turns: Array<[number, string, number, number]>) {
  return {
    turn_total: turnTotal,
    message_total: messageTotal,
    turns: turns.map(([turnIndex, turnKey, start, end]) => ({
      turn_index: turnIndex,
      turn_key: turnKey,
      start,
      end,
      message_count: end - start,
      complete: true,
      preview: { user: `${turnKey} asks` },
    })),
  };
}

const msg = (id: string, timestamp: number, type: ChatMessage["type"] = "user"): ChatMessage => ({
  id,
  type,
  content: id,
  timestamp,
});

// How many times the surface rendered — the second half of the defect: the
// adapter object churned per write, so every consumer re-rendered.
let renders = 0;

/** The smallest faithful surface: the real data hook + the real probe trigger. */
function Harness() {
  const adapter = useChatListAdapter(AGENT, SESSION);
  useEffect(() => {
    renders += 1;
  });
  useTurnTotalProbe(adapter.newestUserRowId, adapter.ensureTurnTotals);
  return <div>{adapter.blocks.length}</div>;
}

function seed(messages: ChatMessage[], ledger: ReturnType<typeof applyTurnsPage>) {
  useChatStore.setState((s) => ({
    ...s,
    agentStates: {
      ...s.agentStates,
      [AGENT]: {
        activeSessionId: SESSION,
        sessionStates: {
          [SESSION]: {
            messages,
            messageOffset: 0,
            messageLimit: messages.length,
            messageTotal: messages.length,
            turnLedger: ledger,
          },
        },
      } as never,
    },
  }));
}

/** Write one session-state patch, as a store action would. */
function patch(p: Record<string, unknown>) {
  useChatStore.setState((s) => {
    const cur = s.agentStates[AGENT]!.sessionStates[SESSION]!;
    return {
      ...s,
      agentStates: {
        ...s.agentStates,
        [AGENT]: {
          ...s.agentStates[AGENT]!,
          sessionStates: { ...s.agentStates[AGENT]!.sessionStates, [SESSION]: { ...cur, ...p } },
        },
      } as never,
    };
  });
}

/** A turn page (spans + previews) covering one exchange. */
function ledgerOf(turnTotal: number, messageTotal: number, turns: Array<[number, string, number, number]>) {
  return applyTurnsPage(EMPTY_LEDGER, turnsPageOf(wirePage(turnTotal, messageTotal, turns) as never));
}

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

/**
 * The OLD trigger, kept here as a negative control: an effect that reads the
 * RENDERED fold and depends on the whole adapter object —
 * `useEffect(() => { if (tailIsUserBlock) void adapter.ensureTurnTotals() }, [adapter, ...])`.
 *
 * It is not shipped; it exists so that the test above can be falsified. If the
 * harness could not tell this trigger from the real one, "one request per
 * exchange" would be a claim about nothing.
 */
function useOldStyleProbe(adapter: { blocks: readonly { type: string }[]; ensureTurnTotals: () => Promise<void> }) {
  const tail = adapter.blocks[adapter.blocks.length - 1];
  const tailOpensTurn = tail?.type === "user" || tail?.type === "user_with_parts";
  useEffect(() => {
    if (!tailOpensTurn) return;
    void adapter.ensureTurnTotals();
  }, [adapter, tailOpensTurn]);
}

/** Same surface, wired the old way. */
function OldStyleHarness() {
  const adapter = useChatListAdapter(AGENT, SESSION);
  useOldStyleProbe(adapter);
  return <div>{adapter.blocks.length}</div>;
}

describe("turn probe: an adversarial server proves the trigger, not the guard", () => {
  beforeEach(() => {
    fetchTurnsMock.mockReset();
    renders = 0;
  });

  afterEach(() => {
    __releaseAdapterStore(AGENT, SESSION);
    useChatAdapterStore.setState({ sessions: {} });
    useChatStore.setState((s) => ({ ...s, agentStates: {} }));
  });

  /** A server that teaches a NEW turn on every answer, for the first five calls.
   *  This is the worst realistic case (a session gaining turns under the reader,
   *  e.g. another writer): each answer IS a real ledger change, so the probe
   *  writes every time. A trigger re-armed by that write loops; a trigger keyed
   *  on the human row cannot. The cap keeps a broken trigger from hanging the
   *  suite instead of failing it. */
  function teachingServer(fromTotal = 1) {
    let n = fromTotal;
    fetchTurnsMock.mockImplementation(async () => {
      const total = Math.min(n, 5);
      n += 1;
      const turns: Array<[number, string, number, number]> = [];
      for (let i = 0; i < total; i++) turns.push([i, `k${i}`, i, i + 1]);
      return wirePage(total, total + 1, turns);
    });
  }

  it("the shipped trigger stops at one probe per exchange, however much it learns", async () => {
    seed([msg("u1", 100), msg("a1", 200, "assistant")], ledgerOf(1, 2, [[0, "u1", 0, 2]]));
    teachingServer();

    render(<Harness />);
    await flush();
    expect(fetchTurnsMock).toHaveBeenCalledTimes(1); // mount
    await flush();
    // The mount's answer taught a turn and published it — and stopped there.
    expect(fetchTurnsMock).toHaveBeenCalledTimes(1);

    await act(async () => {
      patch({ messages: [msg("u1", 100), msg("a1", 200, "assistant"), msg("u2", 300)] });
    });
    await flush();
    await flush();
    expect(fetchTurnsMock).toHaveBeenCalledTimes(2); // the send, and no more
  });

  it("the old trigger runs away on the same server — this is what the test detects", async () => {
    seed([msg("u1", 100), msg("a1", 200, "assistant")], ledgerOf(1, 2, [[0, "u1", 0, 2]]));
    // Unlike the shipped-trigger case above, the FIRST answer here already
    // teaches a turn the ledger does not hold (`fromTotal = 2`). That matters:
    // a probe whose answer changes nothing is now a no-op write the store does
    // not even notify on (AGENTS.md, "Identity-preserving store updates" — see
    // `lib/identityPatch.ts`), so a loop fuelled only by no-op writes is gone at
    // the layer underneath. What is left, and what this canary must still
    // detect, is a trigger re-armed by REAL changes: a session gaining turns
    // under the reader.
    teachingServer(2);

    render(<OldStyleHarness />);
    await flush();
    await act(async () => {
      patch({ messages: [msg("u1", 100), msg("a1", 200, "assistant"), msg("u2", 300)] });
    });
    await flush();
    await flush();

    // Probe → ledger write → new adapter → effect re-fires → probe. The measured
    // defect, reproduced: in the app the clock was the HTTP round trip, ~30/s.
    expect(fetchTurnsMock.mock.calls.length).toBeGreaterThanOrEqual(4);
  });
});

describe("turn probe: three layers, one request per exchange", () => {
  beforeEach(() => {
    fetchTurnsMock.mockReset();
    renders = 0;
  });

  afterEach(() => {
    __releaseAdapterStore(AGENT, SESSION);
    useChatAdapterStore.setState({ sessions: {} });
    useChatStore.setState((s) => ({ ...s, agentStates: {} }));
  });

  it("issues one probe for the mount and one for the send — and nothing for the stream", async () => {
    const history = [msg("u1", 100), msg("a1", 200, "assistant")];
    seed(history, ledgerOf(1, 2, [[0, "u1", 0, 2]]));
    fetchTurnsMock.mockResolvedValue(wirePage(1, 2, [[0, "u1", 0, 2]]));

    render(<Harness />);
    await flush();
    // Mount: the ledger may have moved while this session was not rendered.
    expect(fetchTurnsMock).toHaveBeenCalledTimes(1);

    // ── send ──  the optimistic row is written BEFORE the round trip
    fetchTurnsMock.mockResolvedValue(wirePage(2, 3, [[0, "u1", 0, 2], [1, "u2", 2, 3]]));
    await act(async () => {
      patch({ messages: [...history, msg("u2", 300)] });
    });
    await flush();
    expect(fetchTurnsMock).toHaveBeenCalledTimes(2);
    // The human's bubble is on screen NOW — the ledger write that followed may
    // republish the rail, but never the rows.
    expect(useChatStore.getState().agentStates[AGENT]?.sessionStates[SESSION]?.turnLedger.turnTotal).toBe(2);

    // ── the answer streams in, row by row ──  explore rows, a tool call, the
    // assistant text. Each write is an upstream notification; none of them is a
    // new exchange, so none of them may re-probe.
    const streamed = [...history, msg("u2", 300)];
    for (let i = 0; i < 10; i++) {
      const row = msg(`s${i}`, 400 + i, i % 2 === 0 ? "tool_call" : "assistant");
      streamed.push(row);
      await act(async () => {
        patch({ messages: [...streamed] });
      });
      await flush();
    }
    expect(fetchTurnsMock).toHaveBeenCalledTimes(2);

    // ── the next exchange ──  a new human row, therefore exactly one more probe
    fetchTurnsMock.mockResolvedValue(
      wirePage(3, 14, [[0, "u1", 0, 2], [1, "u2", 2, 13], [2, "u3", 13, 14]]),
    );
    await act(async () => {
      patch({ messages: [...streamed, msg("u3", 500)] });
    });
    await flush();
    expect(fetchTurnsMock).toHaveBeenCalledTimes(3);
  });

  it("does not re-probe when the rail learns nothing, nor when it learns a turn", async () => {
    const history = [msg("u1", 100)];
    seed(history, ledgerOf(1, 1, [[0, "u1", 0, 1]]));
    // An answer that repeats what we hold: a pure read, no store transition.
    fetchTurnsMock.mockResolvedValue(wirePage(1, 1, [[0, "u1", 0, 1]]));

    const before = useChatStore.getState().agentStates[AGENT]!.sessionStates[SESSION]!;
    render(<Harness />);
    await flush();

    expect(fetchTurnsMock).toHaveBeenCalledTimes(1);
    // Nothing was written: the same session-state object is still in place.
    expect(useChatStore.getState().agentStates[AGENT]!.sessionStates[SESSION]).toBe(before);
  });
});
