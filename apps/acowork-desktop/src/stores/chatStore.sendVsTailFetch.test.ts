/**
 * A READ must not delete the bubble the human is already looking at.
 *
 * Fresh session, first message. `ChatPanel.handleSend` calls
 * `scrollController.jumpToBottom()` before the store write, because sending is
 * the one unambiguous "take me to the newest message" gesture — and on a session
 * with no cached page (`messageLimit === 0`, which is what "new session" means)
 * the adapter's `scrollToBottom` must FETCH the tail page. That fetch is issued
 * with `replaceCache: true`: a jump replaces the window, it does not extend it.
 *
 * In the same milliseconds `sendMessage` writes the optimistic user row into
 * `messages[]` — the row the human is entitled to see immediately. If the
 * in-flight replacement lands afterwards, the window becomes "the server's tail
 * page", and the server has not heard of that row yet: the bubble is deleted and
 * only returns when the send's own round trip echoes it back (measured ~0.3–0.6 s
 * of a message that was already on screen).
 *
 * This is why the lag was reported as "new session, first message, almost
 * always": a cached, tail-parked session returns from `scrollToBottom` without a
 * request, so there is no replacement to lose the race.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";

vi.mock("../lib/logger", () => ({
  log: { debug: () => {}, info: () => {}, warn: () => {}, error: () => {} },
  setLevel: () => {},
  getLevel: () => "off" as const,
}));

import { useChatStore } from "./chatStore";
import { useAgentStore } from "./agentStore";
import { useAuthStore } from "./authStore";

const AGENT = "com.test.send_race";
const SESSION = "sess-send-race";

interface Wire {
  messages: unknown[];
  offset: number;
  limit: number;
  total: number;
}

let pendingTail: ((body: Wire) => void) | null = null;
let tailGate: Promise<Wire> | null = null;

/** `GET .../messages` answers from a gate we resolve by hand, so the test owns
 *  the ordering instead of racing it. Everything else answers empty. */
function stubFetch() {
  pendingTail = null;
  tailGate = null;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: RequestInfo | URL, init?: RequestInit) => {
      const u = String(url);
      const method = (init?.method ?? "GET").toUpperCase();
      let body: Wire = { messages: [], offset: 0, limit: 0, total: 0 };
      if (method === "GET" && u.includes("/messages?")) {
        if (!tailGate) {
          tailGate = new Promise<Wire>((resolve) => {
            pendingTail = resolve;
          });
        }
        body = await tailGate;
      }
      return {
        ok: true,
        status: 200,
        json: async () => body,
        text: async () => "",
        headers: { get: () => null },
      };
    }),
  );
}

function seedFreshSession() {
  useAgentStore.setState((s) => ({
    agents: {
      ...s.agents,
      [AGENT]: {
        ...(s.agents[AGENT] ?? {}),
        sessions: [
          { session_id: SESSION, created_at: "2026-01-01T00:00:00Z", message_count: 0, title: "new" },
        ],
      },
    },
  }));
  useChatStore.setState((s) => {
    const agent = s.agentStates[AGENT];
    const ss = agent?.sessionStates[SESSION];
    return {
      agentStates: {
        ...s.agentStates,
        [AGENT]: {
          ...agent,
          activeSessionId: SESSION,
          sessionStates: {
            ...agent?.sessionStates,
            [SESSION]: {
              ...ss,
              messages: [],
              attachedContext: [],
              messageOffset: 0,
              messageLimit: 0,
              messageTotal: 0,
              // `loadSequence` gates "is this response still current"; a missing
              // (undefined) one makes `seq = NaN` and every response stale.
              loadSequence: 0,
            },
          },
        },
      },
    } as never;
  });
}

const ss = () => useChatStore.getState().agentStates[AGENT]!.sessionStates[SESSION]!;

async function flush() {
  for (let i = 0; i < 8; i++) await Promise.resolve();
}

describe("a send that races the tail-page replacement", () => {
  beforeEach(() => {
    stubFetch();
    useAuthStore.setState({ account: { user_id: "u-me" } as never });
    seedFreshSession();
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    useChatStore.setState({ agentStates: {} });
    useAgentStore.setState({ agents: {} });
  });

  it("a replacing page does not delete a row this device inserted and the server has not echoed", async () => {
    // Measured in the app (log 20261211_160711, 16:26:06.726 → .764): the
    // bubble was on screen, then chatStore's array went to length 0 and the
    // window to 0+0/0 — the shape of an empty tail page applied with
    // `replaceCache` — and the bubble came back 0.6 s later with the echo.
    // A replacement owns the WINDOW; it cannot own a row the server has not
    // heard of yet. `_isOptimistic` is the marker `sendMessage` already puts
    // on that row (same id survives the round trip, so `mergeMessageWindow`
    // still lets the server's copy win when it lands).
    const optimistic = {
      id: "msg-optimistic-1",
      type: "user",
      content: "hello there",
      timestamp: "2026-01-01T00:00:01Z",
      _isOptimistic: true,
    } as never;
    useChatStore.setState((s) => {
      const agent = s.agentStates[AGENT]!;
      const ss0 = agent.sessionStates[SESSION]!;
      return {
        agentStates: {
          ...s.agentStates,
          [AGENT]: {
            ...agent,
            sessionStates: {
              ...agent.sessionStates,
              [SESSION]: { ...ss0, messages: [optimistic], messageTotal: 1, messageLimit: 1, loadSequence: 0, abortController: null },
            },
          },
        },
      } as never;
    });

    const jump = useChatStore.getState().loadSessionMessages(AGENT, SESSION, undefined, 50, true);
    await flush();
    pendingTail?.({ messages: [], offset: 0, limit: 0, total: 0 });
    await jump;
    await flush();

    expect(ss().messages.map((m) => m.id)).toEqual(["msg-optimistic-1"]);
  });

  it("keeps the optimistic row when the in-flight replacement lands after it", async () => {
    // 1. The send gesture's jump: a fresh session has no page, so this FETCHES
    //    the tail and will REPLACE the window when it lands.
    const jump = useChatStore.getState().loadSessionMessages(AGENT, SESSION, undefined, 50, true);
    await flush();

    // 2. The human's message is written while that fetch is still in flight.
    const send = useChatStore.getState().sendMessage("hello there", AGENT);
    await flush();
    const painted = ss().messages.filter((m) => m.type === "user");
    expect(painted).toHaveLength(1);
    expect(painted[0].content).toBe("hello there");

    // 3. The tail page lands — empty, because the Runtime has not written this
    //    message yet (the POST is still on the wire).
    pendingTail?.({ messages: [], offset: 0, limit: 0, total: 0 });
    await jump;
    await flush();

    // The row the human already saw must survive the read.
    const after = ss().messages.filter((m) => m.type === "user");
    expect(after.map((m) => m.content)).toEqual(["hello there"]);

    await send;
  });
});
