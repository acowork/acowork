/**
 * The restart half of a self-update: after the Gateway or the local node has
 * unpacked its new binaries, the Desktop (which started them) brings them back
 * up instead of telling the user to.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

const h = vi.hoisted(() => ({
  applyGatewayUpdate: vi.fn(),
  applyNodeUpdate: vi.fn(),
  fetchUpdates: vi.fn(),
  stopLocalGateway: vi.fn(),
  startLocalGateway: vi.fn(),
  gateway: {
    localOwnership: "owned" as "owned" | "foreign" | "none",
    localState: "running" as string,
  },
  fetchLocalNodeStatus: vi.fn(),
  stopLocalNode: vi.fn(),
  createLocalNode: vi.fn(),
}));

vi.mock("../lib/updatesApi", () => ({
  applyGatewayUpdate: h.applyGatewayUpdate,
  applyNodeUpdate: h.applyNodeUpdate,
  fetchUpdates: h.fetchUpdates,
  checkDesktopUpdate: async () => null,
  desktopVersion: async () => "0.1.3",
  installDesktopUpdate: async () => {},
}));

vi.mock("../lib/local-node", () => ({
  fetchLocalNodeStatus: h.fetchLocalNodeStatus,
  stopLocalNode: h.stopLocalNode,
  createLocalNode: h.createLocalNode,
}));

vi.mock("./gatewayStore", () => ({
  useGatewayStore: {
    getState: () => ({
      localOwnership: h.gateway.localOwnership,
      localState: h.gateway.localState,
      stopLocalGateway: h.stopLocalGateway,
      startLocalGateway: h.startLocalGateway,
    }),
  },
}));

import { useUpdatesStore } from "./updatesStore";

const applied = { status: "applied", version: "0.1.4", restart_required: true };

beforeEach(() => {
  vi.clearAllMocks();
  h.gateway.localOwnership = "owned";
  h.gateway.localState = "running";
  h.applyGatewayUpdate.mockResolvedValue(applied);
  h.applyNodeUpdate.mockResolvedValue(applied);
  h.fetchUpdates.mockResolvedValue(null);
  h.stopLocalGateway.mockImplementation(async () => {
    h.gateway.localState = "stopped";
  });
  h.startLocalGateway.mockImplementation(async () => {
    h.gateway.localState = "running";
  });
  h.fetchLocalNodeStatus.mockResolvedValue({ enrolled: true, running: true, node_id: "node-1" });
  h.stopLocalNode.mockResolvedValue([42]);
  h.createLocalNode.mockResolvedValue({ pid: 43 });
  useUpdatesStore.setState({ applies: {}, snapshot: null, fetchedAt: 0 });
});

describe("applyUpdate restarts what this Desktop started", () => {
  it("restarts the owned Gateway and drops the row", async () => {
    await useUpdatesStore.getState().applyUpdate();

    expect(h.stopLocalGateway).toHaveBeenCalled();
    expect(h.startLocalGateway).toHaveBeenCalled();
    expect(useUpdatesStore.getState().applies.gateway).toBeUndefined();
  });

  it("leaves a Gateway it does not own alone and says restart is required", async () => {
    h.gateway.localOwnership = "foreign";

    await useUpdatesStore.getState().applyUpdate();

    expect(h.stopLocalGateway).not.toHaveBeenCalled();
    expect(useUpdatesStore.getState().applies.gateway?.phase).toBe("done");
  });

  it("restarts the local node and ignores a node on another host", async () => {
    await useUpdatesStore.getState().applyUpdate("node-1");
    expect(h.stopLocalNode).toHaveBeenCalled();
    expect(h.createLocalNode).toHaveBeenCalledWith({ silent: true });

    vi.clearAllMocks();
    useUpdatesStore.setState({ applies: {} });
    h.applyNodeUpdate.mockResolvedValue(applied);
    h.fetchLocalNodeStatus.mockResolvedValue({ enrolled: true, running: true, node_id: "other" });

    await useUpdatesStore.getState().applyUpdate("node-1");
    expect(h.stopLocalNode).not.toHaveBeenCalled();
    expect(useUpdatesStore.getState().applies["node-1"]?.phase).toBe("done");
  });
});
