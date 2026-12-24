/**
 * Launch-time local-Node question (replaces the AgentList amber banner).
 *
 * Pinned behaviours:
 *   - enrolled + not running → resume silently, no dialog (the old
 *     auto-start guarantee survives the banner's removal);
 *   - already running → nothing at all;
 *   - not enrolled → ONE dialog; Confirm spawns, Cancel closes;
 *   - "don't ask again" writes the existing `autoStartLocalNode` flag — no
 *     second persisted key.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";

const h = vi.hoisted(() => ({
  invoke: vi.fn(),
  addToast: vi.fn(),
  setAutoStart: vi.fn(),
  fetchNodes: vi.fn(async () => {}),
  settings: {
    gatewayMode: "remote",
    gatewayUrl: "http://10.0.0.5:19876",
    autoStartLocalNode: true,
  },
}));

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: h.invoke }));
vi.mock("../common/ToastProvider", () => ({
  useToast: () => ({ addToast: h.addToast }),
  showToast: vi.fn(),
}));
vi.mock("../../lib/logger", () => ({
  log: { info: vi.fn(), warn: vi.fn(), error: vi.fn() },
}));
vi.mock("../../stores/authStore", () => ({
  useAuthStore: (selector: (s: unknown) => unknown) => selector({ account: { user_id: "u1" } }),
}));
vi.mock("../../stores/settingsStore", () => ({
  useSettingsStore: (selector: (s: unknown) => unknown) =>
    selector({ ...h.settings, setAutoStartLocalNode: h.setAutoStart }),
}));
vi.mock("../../stores/gatewayStore", () => ({
  useGatewayStore: (selector: (s: unknown) => unknown) => selector({ status: "connected" }),
}));
vi.mock("../../stores/agentStore", () => {
  const store = (selector: (s: unknown) => unknown) => selector({});
  (store as { getState?: unknown }).getState = () => ({ fetchNodes: h.fetchNodes });
  return { useAgentStore: store };
});

import { LocalNodeLaunchPrompt } from "./LocalNodeLaunchPrompt";

const dialog = () => screen.queryByRole("alertdialog");

beforeEach(() => {
  h.invoke.mockReset();
  h.addToast.mockReset();
  h.setAutoStart.mockReset();
  h.fetchNodes.mockReset();
  h.settings.autoStartLocalNode = true;
  h.settings.gatewayMode = "remote";
});

afterEach(() => cleanup());

describe("LocalNodeLaunchPrompt", () => {
  it("resumes an enrolled machine silently, without a dialog", async () => {
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "local_node_status") return { enrolled: true, running: false };
      if (command === "create_local_node") return { pid: 42 };
      throw new Error(`unexpected command: ${command}`);
    });
    render(<LocalNodeLaunchPrompt />);

    await waitFor(() =>
      expect(h.invoke).toHaveBeenCalledWith("create_local_node", { silent: true }),
    );
    expect(dialog()).toBeNull();
  });

  it("treats a relay Gateway as remote: resumes the enrolled node on launch", async () => {
    h.settings.gatewayMode = "relay";
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "local_node_status") return { enrolled: true, running: false };
      if (command === "create_local_node") return { pid: 43 };
      throw new Error(`unexpected command: ${command}`);
    });
    render(<LocalNodeLaunchPrompt />);

    await waitFor(() =>
      expect(h.invoke).toHaveBeenCalledWith("create_local_node", { silent: true }),
    );
  });

  it("does nothing when the local node is already running", async () => {
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "local_node_status") return { enrolled: true, running: true };
      throw new Error(`unexpected command: ${command}`);
    });
    render(<LocalNodeLaunchPrompt />);

    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("local_node_status"));
    expect(dialog()).toBeNull();
  });

  it("asks once on an unenrolled machine and spawns on confirm", async () => {
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "local_node_status") return { enrolled: false, running: false };
      if (command === "create_local_node") return { pid: 7, was_enrolled: false };
      throw new Error(`unexpected command: ${command}`);
    });
    render(<LocalNodeLaunchPrompt />);

    await waitFor(() => expect(dialog()).toBeTruthy());
    fireEvent.click(screen.getByRole("button", { name: "agentList.createLocalNode" }));

    await waitFor(() =>
      expect(h.invoke).toHaveBeenCalledWith("create_local_node"),
    );
    expect(h.addToast).toHaveBeenCalledWith(
      expect.objectContaining({ message: "agentList.localNodeCreated" }),
    );
    expect(h.fetchNodes).toHaveBeenCalled();
    await waitFor(() => expect(dialog()).toBeNull());
  });

  it("never asks again once the dialog's checkbox was ticked", async () => {
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "local_node_status") return { enrolled: false, running: false };
      throw new Error(`unexpected command: ${command}`);
    });
    render(<LocalNodeLaunchPrompt />);

    await waitFor(() => expect(dialog()).toBeTruthy());
    fireEvent.click(screen.getByRole("checkbox"));
    fireEvent.click(screen.getByRole("button", { name: "common.cancel" }));

    await waitFor(() => expect(dialog()).toBeNull());
    expect(h.setAutoStart).toHaveBeenCalledWith(false);
    expect(h.invoke.mock.calls.some((c) => c[0] === "create_local_node")).toBe(false);
  });

  it("stays quiet when the user turned auto-start off", async () => {
    h.settings.autoStartLocalNode = false;
    render(<LocalNodeLaunchPrompt />);

    await new Promise((r) => setTimeout(r, 20));
    expect(h.invoke).not.toHaveBeenCalled();
    expect(dialog()).toBeNull();
  });
});
