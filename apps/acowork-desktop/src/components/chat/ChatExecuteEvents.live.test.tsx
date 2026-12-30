// @vitest-environment jsdom
/**
 * The host transcript is re-read when a row ARRIVES, not on a timer.
 *
 * Regression for the group chat's stale delegation cards: the old hook polled
 * only while it had found NOTHING, so a host log that already held an earlier
 * delegation never learned about the next `intent_send` — the 「已派发任务」 card
 * appeared only after the surface remounted (switch chat, switch back).
 *
 * The live signal is the chat host's own `record_complete` row, which the
 * runtime republishes onto the parent plane and `chatStore` writes into
 * `sessionStates[host].messages`. One arrival → one re-read; a burst while a
 * read is in flight → exactly one more.
 */
import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../../lib/config", () => ({ getGatewayUrl: () => "http://127.0.0.1:1" }));
vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { useChatExecuteEvents } from "./ChatExecuteEvents";
import { useChatStore } from "../../stores/chatStore";

const AGENT = "agent-a";
const HOST = "chat-host-1";
const HOSTS = [{ agentId: AGENT, hostSessionId: HOST }];

function deferred<T>() {
  let resolve!: (v: T) => void;
  const promise = new Promise<T>((r) => (resolve = r));
  return { promise, resolve };
}

/** Append live rows to the host session, the way `record_complete` does. */
function pushRows(count: number) {
  act(() => {
    useChatStore.setState((s) => {
      const agent = s.agentStates[AGENT];
      const host = agent?.sessionStates[HOST];
      return {
        agentStates: {
          ...s.agentStates,
          [AGENT]: {
            ...agent,
            sessionStates: {
              ...agent?.sessionStates,
              [HOST]: {
                ...host,
                messages: [...Array.from({ length: count }, (_, i) => ({ id: `r${i}` }))],
              } as never,
            },
          } as never,
        },
      };
    });
  });
}

describe("useChatExecuteEvents", () => {
  let calls = 0;
  let queue: ReturnType<typeof deferred<{ ok: boolean; json: () => Promise<unknown> }>>[] = [];

  beforeEach(() => {
    calls = 0;
    queue = [];
    useChatStore.setState({ agentStates: {} } as never);
    vi.stubGlobal("fetch", () => {
      calls += 1;
      const d = deferred<{ ok: boolean; json: () => Promise<unknown> }>();
      queue.push(d);
      return d.promise;
    });
  });

  it("re-reads the host log when a live row lands, with no timer running", async () => {
    const { unmount } = renderHook(() => useChatExecuteEvents(HOSTS));
    expect(calls).toBe(1); // the cold snapshot

    await act(async () => { queue[0]!.resolve({ ok: true, json: async () => ({ messages: [] }) }); });
    await waitFor(() => expect(calls).toBe(1));

    pushRows(1);
    await waitFor(() => expect(calls).toBe(2));
    await act(async () => { queue[1]!.resolve({ ok: true, json: async () => ({ messages: [] }) }); });

    unmount();
  });

  it("coalesces rows that land while a read is in flight into one re-read", async () => {
    renderHook(() => useChatExecuteEvents(HOSTS));
    expect(calls).toBe(1);

    pushRows(1); // arrives mid-flight
    pushRows(2);
    expect(calls).toBe(1);

    await act(async () => { queue[0]!.resolve({ ok: true, json: async () => ({ messages: [] }) }); });
    await waitFor(() => expect(calls).toBe(2));

    pushRows(3); // lands while the queued re-read is in flight
    await act(async () => { queue[1]!.resolve({ ok: true, json: async () => ({ messages: [] }) }); });
    await waitFor(() => expect(calls).toBe(3));

    await act(async () => { queue[2]!.resolve({ ok: true, json: async () => ({ messages: [] }) }); });
    await new Promise((r) => setTimeout(r, 0));
    expect(calls).toBe(3); // and no more — the burst cost one request, not three
  });

  /** The coalescing flag is per host key: a chat switch mid-read still gets
   *  its own snapshot instead of being swallowed by the old host's in-flight. */
  it("reads the new host when the key changes while a read is in flight", async () => {
    const { rerender } = renderHook(
      ({ hosts }: { hosts: typeof HOSTS }) => useChatExecuteEvents(hosts),
      { initialProps: { hosts: HOSTS } },
    );
    expect(calls).toBe(1);

    rerender({ hosts: [{ agentId: AGENT, hostSessionId: "chat-host-2" }] });
    expect(calls).toBe(2);

    await act(async () => {
      queue[0]!.resolve({ ok: true, json: async () => ({ messages: [] }) });
    });
    await act(async () => {
      queue[1]!.resolve({ ok: true, json: async () => ({ messages: [] }) });
    });
    expect(calls).toBe(2);
  });
});
