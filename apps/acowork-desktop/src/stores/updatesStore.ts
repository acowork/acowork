// SPDX-License-Identifier: Apache-2.0
// Copyright the ACowork project contributors.
//
// One update snapshot for the whole Desktop.
//
// Every surface that shows "an upgrade is available" — the sidebar's settings
// gear, the settings nav's General row, the About panel, each node's settings
// gear and its dialog — reads this store instead of fetching `/api/updates`
// on its own. Two copies of the fetch would let the gear and the panel
// disagree about whether a machine is behind, which is the one thing a dot
// must never do.

import { create } from "zustand";
import { useSettingsStore } from "./settingsStore";
import { useGatewayStore } from "./gatewayStore";
import { createLocalNode, fetchLocalNodeStatus, stopLocalNode } from "../lib/local-node";
import {
  applyGatewayUpdate,
  applyNodeUpdate,
  checkDesktopUpdate,
  desktopVersion,
  fetchUpdates,
  installDesktopUpdate,
  waitForApplyJob,
  type CoreApplyJob,
  type DesktopUpdate,
  type UpdatesSnapshot,
} from "../lib/updatesApi";

/**
 * How long a snapshot is reused before the next `refresh()` goes out. The
 * verdict is about published releases, so minutes are plenty; the connections
 * on this machine fire far more often than that.
 */
const REFRESH_MS = 5 * 60 * 1000;

/**
 * Re-read gate while the Gateway still has no release-channel answer. "Not
 * checked yet" is a transient state — the Gateway retries the lookup a minute
 * later — so the panel must not sit on that verdict for five minutes.
 */
const RETRY_MS = 15 * 1000;

/** An apply in progress lives here, not in the button: the settings dialog
 *  closes and reopens while the Gateway is still unpacking a tarball, and the
 *  row has to still say so when it comes back. */
export interface ApplyState {
  phase: "applying" | "done" | "error";
  error?: string;
  /** The host apply as the Gateway reported it — what the progress bar draws.
   *  Absent for a node, which answers in one piece with no progress channel. */
  job?: CoreApplyJob;
}

/** `"gateway"` for this host, `"desktop"` for the shell, else the node id. */
export type ApplyKey = string;

interface UpdatesState {
  /** `GET /api/updates` as the Gateway answered it; null = not read (yet). */
  snapshot: UpdatesSnapshot | null;
  /** The shell's own version, or null where there is no Tauri host. */
  shellVersion: string | null;
  /** The shell updater's verdict; null = up to date, unknown, or unreachable. */
  shellUpdate: DesktopUpdate | null;
  /** When the last check went out (ms) — the reuse gate above. */
  fetchedAt: number;
  /** Per-machine apply state, keyed by `ApplyKey`. Absent = never asked. */
  applies: Record<ApplyKey, ApplyState>;
  /**
   * Re-read the status. Advisory throughout: an unreachable Gateway or a
   * failed release-channel lookup yields `null`, never an error state, because
   * a machine that cannot reach GitHub is not a broken deployment.
   */
  refresh: (force?: boolean) => Promise<void>;
  /** Upgrade this Gateway host (no `nodeId`) or one node. */
  applyUpdate: (nodeId?: string) => Promise<void>;
  /** Upgrade the Desktop shell itself — returns only on failure. */
  applyDesktopUpdate: () => Promise<void>;
}

export const useUpdatesStore = create<UpdatesState>((set, get) => ({
  snapshot: null,
  shellVersion: null,
  shellUpdate: null,
  fetchedAt: 0,
  applies: {},
  async refresh(force = false) {
    if (!force && Date.now() - get().fetchedAt < (get().snapshot?.target ? REFRESH_MS : RETRY_MS)) return;
    // Stamped before the await: two surfaces mounting in the same frame ask
    // once, not twice.
    set({ fetchedAt: Date.now() });
    const gatewayUrl = useSettingsStore.getState().gatewayUrl;
    const [snapshot, shellVersion, shellUpdate] = await Promise.all([
      fetchUpdates(gatewayUrl).catch(() => null),
      desktopVersion(),
      checkDesktopUpdate(),
    ]);
    set({ snapshot, shellVersion, shellUpdate });
  },
  async applyUpdate(nodeId) {
    const key = nodeId ?? "gateway";
    if (get().applies[key]?.phase === "applying") return;
    const setKey = (state: ApplyState | undefined) =>
      set((s) => {
        const applies = { ...s.applies };
        if (state) applies[key] = state;
        else delete applies[key];
        return { applies };
      });
    setKey({ phase: "applying" });
    try {
      const gatewayUrl = useSettingsStore.getState().gatewayUrl;
      const failure = await runApply(gatewayUrl, nodeId, (job) =>
        setKey({ phase: "applying", job }),
      );
      if (failure) {
        setKey({ phase: "error", error: failure });
        return;
      }
      // The replaced binaries only take effect on the next process start, and
      // on this machine the Desktop is the one that starts them — so it does,
      // instead of telling the user to do it. A Gateway or node this Desktop
      // does not own (remote host, or a Gateway someone else started) cannot
      // be restarted from here: that path keeps the "restart required" text.
      const restarted = nodeId
        ? await restartLocalNode(nodeId)
        : await restartOwnedGateway();
      if (!restarted) {
        setKey({ phase: "done" });
        return;
      }
      // The row must now read "up to date", which needs the Gateway's own
      // answer about its new version.
      setKey(undefined);
      await get().refresh(true);
    } catch (e) {
      setKey({ phase: "error", error: e instanceof Error ? e.message : String(e) });
    }
  },
  async applyDesktopUpdate() {
    if (get().applies.desktop?.phase === "applying") return;
    const mark = (state: ApplyState | undefined) =>
      set((s) => {
        const applies = { ...s.applies };
        if (state) applies.desktop = state;
        else delete applies.desktop;
        return { applies };
      });
    mark({ phase: "applying" });
    try {
      // A success relaunches the app, so the button stays busy until the
      // window goes away; only a failure has something to say.
      await installDesktopUpdate();
      mark(undefined);
    } catch (e) {
      mark({ phase: "error", error: e instanceof Error ? e.message : String(e) });
    }
  },
}));

/**
 * Ask for the upgrade and wait for the binaries to land. Returns the failure
 * text, or `null` when the bundle is on disk.
 *
 * The two rows answer differently on purpose: the Gateway host accepts the
 * work and reports it as a job (`POST /api/updates/apply` → poll), a node
 * answers in one piece over the control plane. Both are "nothing restarts
 * here" — the caller restarts.
 */
async function runApply(
  gatewayUrl: string,
  nodeId: string | undefined,
  onJob: (job: CoreApplyJob) => void,
): Promise<string | null> {
  if (nodeId) {
    const result = await applyNodeUpdate(gatewayUrl, nodeId);
    const failed = result.status === "failed" || result.status === "unknown_target";
    return failed ? (result.error ?? result.status) : null;
  }
  const ack = await applyGatewayUpdate(gatewayUrl);
  if (ack.status === "failed" || ack.status === "unknown_target") {
    return ack.error ?? ack.status;
  }
  // `current` means the Gateway found nothing to install — already done.
  if (ack.status !== "applying") return null;
  if (ack.job) onJob(ack.job);
  const job = await waitForApplyJob(gatewayUrl, onJob);
  return job.phase === "failed" ? (job.error ?? "failed") : null;
}

/**
 * Restart the Gateway this Desktop spawned, so the freshly unpacked binaries
 * take effect now. The same stop/start pair the settings panel's restart
 * button uses — nothing here reinvents process control.
 *
 * `false` when the Gateway on screen is not this Desktop's child (remote mode,
 * or one started outside Tauri): killing it would be a favour nobody asked
 * for, and the caller falls back to "restart required".
 */
async function restartOwnedGateway(): Promise<boolean> {
  const gateway = useGatewayStore.getState();
  if (gateway.localOwnership !== "owned") return false;
  await gateway.stopLocalGateway();
  await gateway.startLocalGateway();
  return useGatewayStore.getState().localState === "running";
}

/**
 * Restart this machine's node if `nodeId` is it. `stop_local_node_process` +
 * `create_local_node` is the only way the Desktop can bring up the newly
 * unpacked `acowork-node`; a node on another host is unreachable from here.
 */
async function restartLocalNode(nodeId: string): Promise<boolean> {
  const status = await fetchLocalNodeStatus().catch(() => null);
  if (status?.node_id !== nodeId) return false;
  await stopLocalNode();
  await createLocalNode({ silent: true });
  const after = await fetchLocalNodeStatus().catch(() => null);
  return after?.running === true;
}

/** Version the release channel publishes, or "" when it is unknown. */
export function updateTarget(snapshot: UpdatesSnapshot | null): string {
  return snapshot?.target ?? "";
}

/** This Gateway host is behind the published release. */
export function gatewayUpdateAvailable(snapshot: UpdatesSnapshot | null): boolean {
  return snapshot?.gateway?.update_available === true;
}

/** One node is behind the published release. */
export function nodeUpdateAvailable(
  snapshot: UpdatesSnapshot | null,
  nodeId: string,
): boolean {
  return (
    snapshot?.nodes.some((n) => n.node_id === nodeId && n.update_available) === true
  );
}

/**
 * Something on this screen can be upgraded: the shell, this Gateway host, or
 * any node the caller can see. The sidebar gear and the settings nav's General
 * row both show one dot for this answer — "there is an update somewhere in
 * settings", not a count.
 */
export function anyUpdateAvailable(
  snapshot: UpdatesSnapshot | null,
  shellUpdate: DesktopUpdate | null,
): boolean {
  return (
    shellUpdate !== null ||
    gatewayUpdateAvailable(snapshot) ||
    (snapshot?.nodes.some((n) => n.update_available) ?? false)
  );
}
