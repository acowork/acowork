/**
 * `chatStore.probeTurnTotal` — a query, not a command.
 *
 * The turn rail re-probes the session's turn count when a new exchange opens
 * (one send ⇒ one `GET /turns`). That is only safe because the probe is
 * IDEMPOTENT: when the server answers exactly what this client already holds,
 * nothing is written, nobody is notified, and no follow-up request is spawned.
 *
 * The regression this pins: the probe used to adopt every non-empty page as a
 * new ledger (the identity guard only covered the totals-only shape), then kick
 * off `syncTurnIndex` unconditionally. A surface that re-probed on "the ledger
 * changed" therefore fed itself at the speed of an HTTP round trip — measured at
 * ~30 requests/s for the 2.6 s between a send and its first answer, each one
 * rebuilding the whole transcript snapshot, which is what delayed the human's
 * own optimistic bubble until the agent's first rows landed.
 *
 * Three facts, then:
 *   1. an answer that teaches nothing performs no store transition at all;
 *   2. it issues no second request (no index sync behind a no-op read);
 *   3. an answer that DOES teach something still lands, once.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const fetchTurnsMock = vi.hoisted(() => vi.fn());

vi.mock("../lib/turns-api", async (importActual) => {
  const actual = await importActual<typeof import("../lib/turns-api")>();
  return { ...actual, fetchTurns: fetchTurnsMock };
});

const { useChatStore } = await import("./chatStore");
const { EMPTY_LEDGER, applyTurnsPage } = await import("../components/chat/turnLedger");

const AGENT = "com.test.turn_probe";
const SESSION = "sess-turn-probe";

/** One `/turns` page as the transport returns it (wire shape, snake_case). */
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

/** Seed a session whose ledger already knows the page the server will repeat. */
function seed(turns: Array<[number, string, number, number]>, turnTotal = turns.length, messageTotal = 9) {
  const page = wirePage(turnTotal, messageTotal, turns);
  const ledger = applyTurnsPage(EMPTY_LEDGER, {
    turnTotal: page.turn_total,
    messageTotal: page.message_total,
    turns: page.turns.map((t) => ({
      turnIndex: t.turn_index,
      turnKey: t.turn_key,
      start: t.start,
      end: t.end,
      messageCount: t.message_count,
      complete: t.complete,
      preview: t.preview,
    })),
  });
  useChatStore.setState((s) => ({
    ...s,
    agentStates: {
      ...s.agentStates,
      [AGENT]: {
        activeSessionId: SESSION,
        sessionStates: {
          [SESSION]: { ...s.agentStates[AGENT]?.sessionStates[SESSION], turnLedger: ledger },
        },
      } as never,
    },
  }));
  return ledger;
}

const sessionState = () =>
  useChatStore.getState().agentStates[AGENT]!.sessionStates[SESSION]!;

describe("probeTurnTotal — an idempotent read", () => {
  beforeEach(() => {
    fetchTurnsMock.mockReset();
  });

  afterEach(() => {
    useChatStore.setState((s) => ({ ...s, agentStates: {} }));
  });

  it("performs no transition and no follow-up request when the answer teaches nothing", async () => {
    seed([[0, "m0", 0, 5], [1, "m5", 5, 9]]);
    const before = sessionState();
    // The server repeats exactly what this client holds — new objects, same facts.
    fetchTurnsMock.mockResolvedValue(wirePage(2, 9, [[0, "m0", 0, 5], [1, "m5", 5, 9]]));

    let notifications = 0;
    const unsub = useChatStore.subscribe(() => { notifications++; });
    await useChatStore.getState().probeTurnTotal(AGENT, SESSION);
    unsub();

    expect(fetchTurnsMock).toHaveBeenCalledTimes(1);
    expect(notifications).toBe(0);
    // Same session-state object: no slice was rewritten, so no subscriber
    // (the rail, the adapter snapshot) can possibly re-render.
    expect(sessionState()).toBe(before);
  });

  it("stays a pure read across repeated probes (the loop the rail used to feed)", async () => {
    seed([[0, "m0", 0, 5], [1, "m5", 5, 9]]);
    const before = sessionState();
    fetchTurnsMock.mockResolvedValue(wirePage(2, 9, [[0, "m0", 0, 5], [1, "m5", 5, 9]]));

    // Ten probes = ten reads of a session that has not moved (one per re-render
    // of a rail whose trigger was too wide). Exactly ten requests, no more.
    for (let i = 0; i < 10; i++) {
      await useChatStore.getState().probeTurnTotal(AGENT, SESSION);
    }

    expect(fetchTurnsMock).toHaveBeenCalledTimes(10);
    expect(sessionState()).toBe(before);
  });

  it("lands a probe that teaches a new turn, once", async () => {
    seed([[0, "m0", 0, 5]]);
    const before = sessionState();
    fetchTurnsMock.mockResolvedValue(wirePage(2, 9, [[0, "m0", 0, 5], [1, "m5", 5, 9]]));

    await useChatStore.getState().probeTurnTotal(AGENT, SESSION);

    const after = sessionState();
    expect(after).not.toBe(before);
    expect(after.turnLedger.turnTotal).toBe(2);
    expect(after.turnLedger.known.get(1)?.turnKey).toBe("m5");
    // The turn the ledger already knew is handed back by identity.
    expect(after.turnLedger.known.get(0)).toBe(before.turnLedger.known.get(0));
  });
});
