/**
 * The restart half of a self-update: after the Gateway or the local node has
 * unpacked its new binaries, the Desktop (which started them) brings them back
 * up instead of telling the user to.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

const h = vi.hoisted(() => ({
  applyGatewayUpdate: vi.fn(),
  applyNodeUpdate: vi.fn(),
  waitForApplyJob: vi.fn(),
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
  waitForApplyJob: h.waitForApplyJob,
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

/** The job the Gateway accepts the host apply with, then reports to the end. */
const job = (phase: string, received = 0) => ({
  phase,
  version: "0.1.4",
  received_bytes: received,
  total_bytes: 80,
  started_at: 1,
});

beforeEach(() => {
  vi.clearAllMocks();
  h.gateway.localOwnership = "owned";
  h.gateway.localState = "running";
  h.applyGatewayUpdate.mockResolvedValue({ status: "applying", job: job("download") });
  h.waitForApplyJob.mockImplementation(async (_url: string, onTick: (j: unknown) => void) => {
    const done = job("done", 80);
    onTick(done);
    return done;
  });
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

describe("a host apply reports what it is doing", () => {
  it("keeps the download and install phases the Gateway reports", async () => {
    const seen: (string | undefined)[] = [];
    h.waitForApplyJob.mockImplementation(async (_url: string, onTick: (j: unknown) => void) => {
      for (const [phase, received] of [["download", 20], ["install", 80]] as const) {
        onTick(job(phase, received));
        seen.push(useUpdatesStore.getState().applies.gateway?.job?.phase);
      }
      return job("done", 80);
    });

    await useUpdatesStore.getState().applyUpdate();

    expect(seen).toEqual(["download", "install"]);
  });

  it("reports a failed job's reason instead of spinning for ever", async () => {
    h.waitForApplyJob.mockResolvedValue({
      ...job("failed", 31),
      error: "GET https://github.com/…: operation timed out",
    });

    await useUpdatesStore.getState().applyUpdate();

    const state = useUpdatesStore.getState().applies.gateway;
    expect(state?.phase).toBe("error");
    expect(state?.error).toContain("timed out");
    expect(h.stopLocalGateway).not.toHaveBeenCalled();
  });

  it("does not wait on a job when the Gateway says there is nothing to install", async () => {
    h.applyGatewayUpdate.mockResolvedValue({ status: "current", version: "0.1.4" });

    await useUpdatesStore.getState().applyUpdate();

    expect(h.waitForApplyJob).not.toHaveBeenCalled();
  });
});
