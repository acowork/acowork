/**
 * Update status for the settings panel, from two authorities.
 *
 * The Gateway / Node rows come from `GET /api/updates`, where every verdict is
 * computed by the Gateway. The Desktop's own row comes from the Tauri updater
 * (`tauri::commands::update`) instead: the shell is not built from this
 * workspace, so the Gateway cannot judge it, and the updater is the only
 * component that can also install it — one authority per unit.
 *
 * No version comparison happens in this file on purpose. The ordering rule
 * lives once, in `acowork_core::update`; the panel this feeds used to rank node
 * versions with `Array.sort`, which reads `0.10.0` as *older* than `0.9.0`.
 */

/** One component's verdict as the Gateway computed it. */
export interface UpdateRow {
  version: string;
  update_available: boolean;
}

/** One Node Agent, with what a client needs to pick its download. */
export interface NodeUpdateRow extends Partial<UpdateRow> {
  node_id: string;
  online: boolean;
  node_name?: string;
  hostname?: string;
  os?: string;
  arch?: string;
}

export interface UpdatesSnapshot {
  /** Version the release channel publishes; empty string = unknown. */
  target: string;
  channel: string;
  target_prerelease: boolean;
  /** This Gateway host (the machine's core runtime). */
  gateway: UpdateRow;
  nodes: NodeUpdateRow[];
  checked_at: string;
}

/** Update checks are advisory: a slow Gateway must not stall the tab. */
const TIMEOUT_MS = 3000;

export async function fetchUpdates(gatewayUrl: string): Promise<UpdatesSnapshot> {
  const resp = await fetch(`${gatewayUrl}/api/updates`, {
    signal: AbortSignal.timeout(TIMEOUT_MS),
  });
  if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
  const data = (await resp.json()) as Partial<UpdatesSnapshot>;
  // Shape guard at the trust boundary: an unrelated 200 (`[]` from a stub, a
  // proxy's error page, an older Gateway without this route) must not reach the
  // panel as a snapshot. Its rows would read `undefined.update_available`.
  if (!data || typeof data !== "object" || !data.gateway || !Array.isArray(data.nodes)) {
    throw new Error("malformed /api/updates payload");
  }
  return data as UpdatesSnapshot;
}

/**
 * The Desktop's own version, or `null` where there is no Tauri host (browser
 * dev, vitest). A null result just omits the shell's row — the Gateway and node
 * rows still render, and nothing claims the Desktop is current when it is not
 * known.
 */
export async function desktopVersion(): Promise<string | null> {
  try {
    const { getVersion } = await import("@tauri-apps/api/app");
    return await getVersion();
  } catch {
    return null;
  }
}

/** Node ids the Gateway flagged as behind the target. */
export function outdatedNodeIds(snapshot: UpdatesSnapshot | null): Set<string> {
  if (!snapshot) return new Set();
  return new Set(
    snapshot.nodes.filter((n) => n.update_available).map((n) => n.node_id),
  );
}

/** A pending Desktop update, as the Tauri updater reported it. */
export interface DesktopUpdate {
  current_version: string;
  version: string;
  notes?: string | null;
}

/**
 * Ask the Rust side whether a newer installer is published.
 *
 * The updater fetches `latest.json`, verifies its signature with the key baked
 * into `tauri.conf.json`, and compares versions — so both the answer and the
 * ordering come from the component that will also run the install. `null`
 * covers "up to date" and "no Tauri host"; a failed check is advisory and is
 * swallowed like the Gateway's, because a release channel that cannot be
 * reached must not look like a broken app.
 */
export async function checkDesktopUpdate(): Promise<DesktopUpdate | null> {
  try {
    const { invoke } = await import("@tauri-apps/api/core");
    // `?? null`: the command answers `Option<UpdateInfo>`, and test hosts
    // stub the bridge with a bare `undefined`.
    return (await invoke<DesktopUpdate | null>("check_update")) ?? null;
  } catch {
    return null;
  }
}

/**
 * Download, verify, install and relaunch. Resolves only if the install did not
 * happen (the success path restarts the app); the caller keeps its spinner
 * until that restart takes the window away.
 */
export async function installDesktopUpdate(): Promise<void> {
  const { invoke } = await import("@tauri-apps/api/core");
  await invoke("install_update");
}

/** What the Gateway answered to an apply request for one of its node agents. */
export interface CoreUpdateResult {
  /** `applied` (bundle on disk), `current` (nothing to do), `failed`. */
  status: "applied" | "current" | "failed" | "unknown_target";
  version?: string;
  message?: string;
  error?: string;
  /** The binaries are replaced but the running process is still the old one. */
  restart_required?: boolean;
}

/**
 * One host apply running (or just finished) on the Gateway — the same shape as
 * an app-install job, because it is the same kind of work and the Desktop
 * draws the same bar for it (`components/apps/InstallProgress.tsx`).
 */
export interface CoreApplyJob {
  phase: "download" | "install" | "done" | "failed";
  version: string;
  received_bytes: number;
  /** 0 when the server sent no `Content-Length`. */
  total_bytes: number;
  started_at: number;
  finished_at?: number | null;
  error?: string | null;
}

/** What `POST /api/updates/apply` accepted (host only — a node answers inline). */
export interface CoreApplyAck {
  status: "applying" | "current" | "failed" | "unknown_target";
  version?: string;
  job?: CoreApplyJob;
  error?: string;
}

/**
 * Ask the Gateway to upgrade its own host's core binaries (RELEASING.md §4).
 *
 * The answer is an acceptance, not a result: the download and unpack run as a
 * job this module then polls (`waitForApplyJob`). The admin-only write gate
 * covers this route, so a non-administrator gets a 403 whose `error` is
 * rendered as-is — the panel does not decide who may replace a deployment's
 * binaries.
 */
export function applyGatewayUpdate(gatewayUrl: string): Promise<CoreApplyAck> {
  return postApply<CoreApplyAck>(gatewayUrl, "/api/updates/apply");
}

/** The host apply in flight, or the last one that ran; `null` when none. */
export async function fetchApplyJob(gatewayUrl: string): Promise<CoreApplyJob | null> {
  const resp = await fetch(`${gatewayUrl}/api/updates/apply-job`, {
    signal: AbortSignal.timeout(TIMEOUT_MS),
  });
  if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
  const body = (await resp.json()) as { job?: CoreApplyJob | null };
  return body?.job ?? null;
}

/** How often a running apply is read back: the same cadence as an install. */
const APPLY_POLL_MS = 1000;

/**
 * Consecutive polls that saw no job before giving up. The record lives in the
 * Gateway's memory, so it disappears only when the process does — and a row
 * that waits for ever is the very bug this job exists to fix.
 */
const APPLY_MISS_LIMIT = 15;

/**
 * Follow the host apply to its end, handing every snapshot to `onTick` (the
 * progress bar). Resolves with the terminal job — `done` or `failed`.
 */
export async function waitForApplyJob(
  gatewayUrl: string,
  onTick: (job: CoreApplyJob) => void,
): Promise<CoreApplyJob> {
  let misses = 0;
  for (;;) {
    // A failed poll is a miss, not the end: the Gateway is busy downloading,
    // and one dropped request must not report an upgrade that is still
    // running as broken.
    const job = await fetchApplyJob(gatewayUrl).catch(() => null);
    if (job) {
      misses = 0;
      onTick(job);
      if (job.phase === "done" || job.phase === "failed") return job;
    } else if (++misses >= APPLY_MISS_LIMIT) {
      throw new Error("the Gateway stopped reporting the update");
    }
    await new Promise((resolve) => setTimeout(resolve, APPLY_POLL_MS));
  }
}

/** Ask the Gateway to upgrade one Node Agent over the control plane. */
export function applyNodeUpdate(gatewayUrl: string, nodeId: string): Promise<CoreUpdateResult> {
  return postApply<CoreUpdateResult>(
    gatewayUrl,
    `/api/updates/nodes/${encodeURIComponent(nodeId)}/apply`,
  );
}

/**
 * A node apply still downloads ~80 MB on the far side before it answers: it
 * crosses the control plane as one command and has no progress channel (the
 * host's own apply reports through `/api/updates/apply-job`).
 */
const APPLY_TIMEOUT_MS = 15 * 60 * 1000;

async function postApply<T>(gatewayUrl: string, path: string): Promise<T> {
  const resp = await fetch(`${gatewayUrl}${path}`, {
    method: "POST",
    signal: AbortSignal.timeout(APPLY_TIMEOUT_MS),
  });
  const body = (await resp.json().catch(() => null)) as (T & { error?: string }) | null;
  if (!resp.ok || !body) {
    throw new Error(body?.error ?? `HTTP ${resp.status}`);
  }
  return body;
}
