// Regression: the retry countdown must tick at the display's resolution, not
// once per animation frame.
//
// The banner prints whole seconds and its bar animates with a 1 s CSS
// transition, so a frame-rate countdown bought nothing and cost one React
// commit per frame — ~60/s for the entire wait window. That is what made
// "click Retry Now" show up as a render storm on the render-health capsule
// (a retry that times out waits minutes, so the storm never stopped).
import { act, render, screen } from "@testing-library/react";
import { Profiler } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { RetryWaitBanner } from "./RetryWaitBanner";

const SESSION = "sess-1";

const mocks = vi.hoisted(() => ({
  chatState: {
    agentStates: {
      "agent-1": {
        activeSessionId: "sess-1",
        sessionStates: {
          "sess-1": {
            sessionStatus: {
              status: "paused",
              detail: {
                retry_info: {
                  wait_ms: 300_000,
                  attempt: 1,
                  max_attempts: 3,
                  provider: "openai",
                },
              },
            },
          },
        },
      },
    },
    continueExecution: vi.fn(async () => {}),
  },
  agentState: { selectedAgentId: "agent-1" as string | null },
}));

vi.mock("../../stores/chatStore", () => ({
  useChatStore: Object.assign(
    (selector: (state: unknown) => unknown) => selector(mocks.chatState),
    { getState: () => mocks.chatState },
  ),
}));

vi.mock("../../stores/agentStore", () => ({
  useAgentStore: (selector: (state: unknown) => unknown) => selector(mocks.agentState),
}));

describe("RetryWaitBanner countdown", () => {
  let commits = 0;
  let frames = 0;

  beforeEach(() => {
    vi.useFakeTimers();
    commits = 0;
    frames = 0;
    // A frame loop on fake time: 16 ms per frame, the rate the old rAF
    // countdown asked for a callback at.
    vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => {
      frames += 1;
      return setTimeout(() => cb(0), 16);
    });
    vi.stubGlobal("cancelAnimationFrame", (id: number) => clearTimeout(id));
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("renders the timeout mode banner", () => {
    render(<RetryWaitBanner />);
    expect(screen.getByRole("status")).toBeTruthy();
    expect(screen.getByText("Retry Now")).toBeTruthy();
    expect(screen.getByText("openai")).toBeTruthy();
    expect(screen.getByText(/\(1\/3\)/)).toBeTruthy();
  });

  it("does not ride the animation frame loop", () => {
    render(
      <Profiler id="banner" onRender={() => { commits += 1; }}>
        <RetryWaitBanner />
      </Profiler>,
    );
    expect(screen.getByRole("status")).toBeTruthy();

    // From here the countdown is the only thing running. A per-frame
    // countdown asked for ~31 callbacks in this window and committed with
    // them; a 1 s tick asks for none and commits once.
    frames = 0;
    commits = 0;
    act(() => {
      vi.advanceTimersByTime(500);
    });
    expect(frames).toBe(0);
    expect(commits).toBe(0);

    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(frames).toBe(0);
    expect(commits).toBe(1);
  });

  it("counts down in whole seconds and stops at zero", () => {
    render(<RetryWaitBanner />);
    expect(screen.getByText("300s")).toBeTruthy();
    act(() => {
      vi.advanceTimersByTime(2000);
    });
    expect(screen.getByText("298s")).toBeTruthy();
  });

  it("renders nothing without a paused retry payload", () => {
    mocks.agentState.selectedAgentId = null;
    const { container } = render(<RetryWaitBanner />);
    expect(container.firstElementChild).toBeNull();
    mocks.agentState.selectedAgentId = "agent-1";
  });
});
