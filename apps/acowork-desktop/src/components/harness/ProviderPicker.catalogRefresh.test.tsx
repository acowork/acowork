//! Regression guard for the catalog-refresh deadline.
//!
//! The refresh used to abort at a flat 60s client-side. The Gateway, however,
//! retries a stalled attempt 5× with a 20s stall ceiling and ≤4s of backoff —
//! a worst case of ~108s that a progressing download can legitimately hit, and
//! aborting inside it cancels the retry instead of just the stall. The client
//! now watches for *silence*: every `progress` event re-arms the window, so a
//! slow-but-alive download survives and a dead one still ends the spinner.

import { describe, it, expect, vi, afterEach } from "vitest";
import { render, screen, fireEvent, act } from "@testing-library/react";
import { ProviderPicker } from "./ProviderPicker";

const SILENCE_MS = 45_000;

function sse(event: string, data: unknown): Uint8Array {
  return new TextEncoder().encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
}

/** Clicks "refresh catalog" and returns a handle that can push SSE bytes into
 *  the mocked response body, plus the AbortSignal the component handed to
 *  fetch. */
async function startRefresh() {
  let push: (chunk: Uint8Array) => void = () => {};
  const body = new ReadableStream<Uint8Array>({
    start(controller) {
      push = (chunk) => controller.enqueue(chunk);
    },
  });
  let signal: AbortSignal | undefined;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (_url: string, init: RequestInit) => {
      signal = init.signal ?? undefined;
      return { ok: true, status: 200, body } as unknown as Response;
    }),
  );

  render(
    <ProviderPicker
      providers={[{ id: "openai", name: "OpenAI", model_count: 40 }]}
      keys={[]}
      onConnect={vi.fn()}
      onAddCustom={vi.fn()}
    />,
  );
  await act(async () => {
    fireEvent.click(screen.getByTestId("refresh-catalog-button"));
  });
  return { push, signal: () => signal };
}

/** Let the pending stream read settle, then fire a progress event. */
async function tickThenProgress(push: (chunk: Uint8Array) => void, bytes: number) {
  await act(async () => {
    push(sse("progress", { bytes, total: 765_000 }));
    await vi.advanceTimersByTimeAsync(SILENCE_MS - 1_000);
  });
}

describe("catalog refresh deadline", () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("survives a download slower than the old 60s cap", async () => {
    vi.useFakeTimers();
    const { push, signal } = await startRefresh();

    // 6 × 44s = 264s of transfer, each tick inside the silence window.
    for (let i = 1; i <= 6; i++) {
      await tickThenProgress(push, i * 100_000);
      expect(signal()?.aborted).toBe(false);
    }
  });

  it("gives up once no progress has arrived for the silence window", async () => {
    vi.useFakeTimers();
    const { push, signal } = await startRefresh();

    await tickThenProgress(push, 100_000);
    expect(signal()?.aborted).toBe(false);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(SILENCE_MS + 1_000);
    });
    expect(signal()?.aborted).toBe(true);
  });
});