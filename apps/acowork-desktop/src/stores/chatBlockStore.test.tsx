/**
 * The block read's re-read lifecycle (ADR-106 D5/D9 + ADR-135 §9).
 *
 * Three properties, all of them silent when they break:
 *
 *   1. an unsettled block is re-read when it mounts — an unread ref, a hole
 *      (`not_found`), an `unreachable` batch, a still-live round;
 *   2. a terminal block is NEVER re-read (D5 — a finished round is history);
 *   3. a chat gaining a row re-reads the live blocks that chat has mounted, and
 *      nothing else. That row is the signal ADR-135 §9 chose over a round
 *      doorbell: the chat agent writes one when its turn ends, so the stream the
 *      surface already reads tells it when to look again.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { act, renderHook } from "@testing-library/react";
import { noteChatRows, useChatBlockStore, useChatBlocks } from "./chatBlockStore";
import type { ChatBlockEntry } from "../lib/chatBlocks";

vi.mock("../lib/chatBlocks", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/chatBlocks")>();
  return { ...actual, fetchChatBlocks: vi.fn() };
});

import { fetchChatBlocks } from "../lib/chatBlocks";

const fetchMock = vi.mocked(fetchChatBlocks);

const CHAT = "chat-1";
const REF = "i-1|s-1|r:1";
/** Settled: nothing re-reads a finished round, so a long advance must be free. */
const IDLE_MS = 15_000;
/** The store batches refs for one frame before it issues a read. */
const BATCH_SLACK = 100;

function entryOf(
  status: ChatBlockEntry["status"],
  projection?: ChatBlockEntry["projection"],
): ChatBlockEntry {
  const [agent_instance_id, agent_session_id, round_id] = REF.split("|");
  return { ref: REF, agent_instance_id, agent_session_id, round_id, status, projection };
}

/** A terminal projection — what a finished round's read returns. */
const done = () =>
  entryOf("ok", {
    round_id: "r:1",
    chat_session_id: CHAT,
    terminal: true,
    status: "completed",
    answer: { body: "shipped", ts: "2026-11-03T09:02:43.378Z" },
  });

function seedPending() {
  useChatBlockStore.setState({ blocks: { [REF]: entryOf("pending") } });
}

beforeEach(() => {
  vi.useFakeTimers();
  // The store is a module singleton and the mount registry lives beside it:
  // leftovers from one test would decide the next one's fetch counts.
  useChatBlockStore.setState({ blocks: {}, pending: {}, inFlight: {} });
  fetchMock.mockReset();
  fetchMock.mockResolvedValue([entryOf("pending")]);
});

afterEach(async () => {
  // Drain what the test queued before the clock is thrown away: the store is a
  // module singleton, and a timer scheduled under a discarded fake clock never
  // fires again — its queue would sit there and decide the next test's counts.
  await act(async () => {
    await vi.advanceTimersByTimeAsync(IDLE_MS * 6);
  });
  vi.useRealTimers();
});

describe("the mount read", () => {
  it("reads a ref it does not hold, batched per chat", async () => {
    renderHook(() => useChatBlocks(CHAT, [REF]));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(BATCH_SLACK);
    });
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(fetchMock).toHaveBeenCalledWith([REF]);
  });

  it("re-reads a hole on the next mount — `not_found` is provisional, not a fact", async () => {
    // The read that raced the round's write caches `not_found`. Skipping it left
    // the newest rounds' answers permanently blank while older ones drew fine.
    useChatBlockStore.setState({ blocks: { [REF]: entryOf("not_found") } });
    renderHook(() => useChatBlocks(CHAT, [REF]));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(BATCH_SLACK);
    });
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(fetchMock).toHaveBeenCalledWith([REF]);
  });

  it("re-reads a terminal block that has no answer", async () => {
    // Terminal-but-empty is the shape a read takes when the execution record
    // lost its answer coordinate. Cached as history it stayed empty forever, and
    // the surface that mounted after that read drew one answer fewer than the
    // one that had seen the round live.
    useChatBlockStore.setState({
      blocks: {
        [REF]: entryOf("ok", {
          round_id: "r:1",
          terminal: true,
          status: "completed",
          answer: null,
        }),
      },
    });
    renderHook(() => useChatBlocks(CHAT, [REF]));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(BATCH_SLACK);
    });
    expect(fetchMock).toHaveBeenCalledWith([REF]);
  });

  it("never re-reads a terminal block (D5)", async () => {
    useChatBlockStore.setState({ blocks: { [REF]: done() } });
    renderHook(() => useChatBlocks(CHAT, [REF]));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(IDLE_MS * 4);
    });
    expect(fetchMock).not.toHaveBeenCalled();
  });

});

describe("noteChatRows (ADR-135 §9 — the chat log is the signal)", () => {
  it("re-reads a live block when its chat gains rows", async () => {
    // The chat agent writes a row when its turn ends (D22), so a new row means
    // the run bubble may have settled. This is the prompt flip without a
    // round doorbell.
    seedPending();
    renderHook(() => useChatBlocks(CHAT, [REF]));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(BATCH_SLACK);
    });
    fetchMock.mockClear();
    await act(async () => {
      expect(noteChatRows(CHAT)).toBe(1);
      await vi.advanceTimersByTimeAsync(50);
    });
    expect(fetchMock).toHaveBeenCalledWith([REF]);
  });

  it("leaves a settled block alone (D5 — a finished round is history)", async () => {
    useChatBlockStore.setState({ blocks: { [REF]: done() } });
    renderHook(() => useChatBlocks(CHAT, [REF]));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(BATCH_SLACK);
    });
    fetchMock.mockClear();
    await act(async () => {
      expect(noteChatRows(CHAT)).toBe(0);
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("asks for nothing from a chat no surface is showing", async () => {
    seedPending();
    renderHook(() => useChatBlocks(CHAT, [REF]));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(BATCH_SLACK);
    });
    fetchMock.mockClear();
    await act(async () => {
      expect(noteChatRows("other-chat")).toBe(0);
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(fetchMock).not.toHaveBeenCalled();
  });
});
