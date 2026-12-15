/**
 * The avatar bytes are served by the Agent's own Runtime. Until it is up
 * the `/avatar-file` endpoint answers 503 and the old code rendered the
 * builtin fallback — a wrong picture for the whole restart window. The
 * liveness fact the sidebar already shows (`meta.alive`) gates the fetch:
 * offline + nothing cached → neutral placeholder, never a fetch, never a
 * wrong icon.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { cleanup, render, waitFor } from "@testing-library/react";
import { AgentAvatar } from "./AgentAvatar";
import { clearAuthedImageCache } from "./AuthedImage";
import { useAgentStore } from "../../stores/agentStore";

const INSTANCE = "11111111-2222-4333-8444-555555555555";

function seedAgent(alive: boolean): void {
  useAgentStore.setState({
    agents: {
      [INSTANCE]: {
        meta: {
          instance_id: INSTANCE,
          agent_id: "github.ponytail",
          name: "Ponytail.Rel",
          version: "1.1.1",
          alive,
          lifecycle: alive ? "sessions_ready" : "offline",
          running: alive,
          connected: alive,
          ready: alive,
          dev_mode: false,
        },
      },
    },
  } as never);
}

let originalFetch: typeof globalThis.fetch;
let originalCreate: unknown;
let originalRevoke: unknown;

beforeEach(() => {
  originalFetch = globalThis.fetch;
  originalCreate = URL.createObjectURL;
  originalRevoke = URL.revokeObjectURL;
  URL.createObjectURL = vi.fn(() => "blob:avatar");
  URL.revokeObjectURL = vi.fn();
  clearAuthedImageCache();
});

afterEach(() => {
  cleanup();
  clearAuthedImageCache();
  useAgentStore.setState({ agents: {} } as never);
  globalThis.fetch = originalFetch;
  URL.createObjectURL = originalCreate as typeof URL.createObjectURL;
  URL.revokeObjectURL = originalRevoke as typeof URL.revokeObjectURL;
});

describe("AgentAvatar while the Runtime is down", () => {
  it("renders the placeholder and never fetches", () => {
    const fetchSpy = vi.fn();
    globalThis.fetch = fetchSpy as unknown as typeof globalThis.fetch;
    seedAgent(false);

    const { container } = render(
      <AgentAvatar agentId={INSTANCE} avatarUrl="assets/avatar.png" version="1.1.1" />,
    );

    expect(container.querySelector('[role="img"][aria-label="avatar pending"]')).toBeTruthy();
    expect(container.querySelector("img")).toBeNull();
    expect(fetchSpy).not.toHaveBeenCalled();
  });

  it("fetches and renders the image once the Runtime is up", async () => {
    globalThis.fetch = vi.fn(async () => ({
      ok: true,
      status: 200,
      blob: async () => new Blob(["bytes"]),
    })) as unknown as typeof globalThis.fetch;
    seedAgent(true);

    const { container } = render(
      <AgentAvatar agentId={INSTANCE} avatarUrl="assets/avatar.png" version="1.1.1" />,
    );

    await waitFor(() =>
      expect(container.querySelector("img")?.getAttribute("src")).toBe("blob:avatar"),
    );
  });
});
