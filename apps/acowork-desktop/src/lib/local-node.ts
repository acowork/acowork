/**
 * Local-node IPC adapter (ADR-087) — the one place that knows the Tauri
 * command names and their payload shapes.
 *
 * Layering: `invoke` is an adapter concern, so it lives here in `lib/`, not
 * in a component. Four surfaces ask the same two questions (the launch
 * dialog, the AgentList "+" menu, the agent-library empty state, the
 * onboarding node step); they all go through this file so a renamed
 * command or a changed payload is a one-file edit.
 *
 * Whatever is decided from these answers (ask vs. resume, which toast) stays
 * with the caller — that differs per surface and is not this layer's job.
 */
import { invoke } from "@tauri-apps/api/core";

/** Exact error token from `create_local_node` when a foreign local stack
 *  still owns `:19876` / `:19900`. Matched before showing the claim dialog. */
export const LOCAL_STACK_OCCUPIED = "local_stack_occupied";

export interface LocalNodeStatus {
  /** This machine has an identity bound to an account (`node_token`). */
  enrolled: boolean;
  /** A node process for this machine's identity is alive. */
  running: boolean;
  /** This machine's node id (`identity.json`), `null` before first enroll.
   *  The session bootstrap claims it (ADR-087 D7). */
  node_id?: string | null;
}

export interface CreateLocalNodeResult {
  pid?: number;
  was_enrolled?: boolean;
  already_running?: boolean;
  /** Silent call on a machine with no enrollment — nothing was spawned. */
  skipped_not_enrolled?: boolean;
}

/** Whether this machine's local Gateway/Node stack conflicts with the
 *  Desktop's currently connected Gateway. */
export interface LocalGatewayStackProbe {
  occupied: boolean;
  gateway_running: boolean;
  node_running: boolean;
  local_gw_id?: string | null;
  target_gw_id?: string | null;
}

export interface LocalGatewayStackStopResult {
  gateway_pids: number[];
  node_pids: number[];
}

/** Read-only state; never touches the bundled binary. */
export function fetchLocalNodeStatus(): Promise<LocalNodeStatus> {
  return invoke<LocalNodeStatus>("local_node_status");
}

/** Probe loopback Gateway + Node occupancy vs the connected Gateway. */
export function probeLocalGatewayStack(): Promise<LocalGatewayStackProbe> {
  return invoke<LocalGatewayStackProbe>("probe_local_gateway_stack");
}

/**
 * Stop the local Gateway and its bound Node together (Gateway first so its
 * supervisor cannot respawn the Node).
 */
export function stopLocalGatewayStack(): Promise<LocalGatewayStackStopResult> {
  return invoke<LocalGatewayStackStopResult>("stop_local_gateway_stack");
}

/**
 * Stop this machine's node process. Resolves with the PIDs killed (`[]` when
 * none was running) — the caller spawns a fresh one with [`createLocalNode`],
 * which is how a replaced `acowork-node` binary starts running.
 */
export function stopLocalNode(): Promise<number[]> {
  return invoke<number[]>("stop_local_node_process");
}

/**
 * Spawn (or resume) the bundled `acowork-node`.
 *
 * `silent` marks the launch-time path: it only RESUMES an existing
 * enrollment and returns `skipped_not_enrolled` instead of minting a token,
 * because first-time enrollment is an explicit user action.
 *
 * Refuses with [`LOCAL_STACK_OCCUPIED`] when a foreign local Gateway/Node
 * still owns the shared ports — callers must confirm, call
 * [`stopLocalGatewayStack`], then retry.
 */
export function createLocalNode(opts: { silent?: boolean } = {}): Promise<CreateLocalNodeResult> {
  // The Rust command takes `silent: Option<bool>`; an absent argument is the
  // ordinary (enrolling) call, which is what most callers want.
  return opts.silent
    ? invoke<CreateLocalNodeResult>("create_local_node", { silent: true })
    : invoke<CreateLocalNodeResult>("create_local_node");
}

/** True when a Tauri/`invoke` error is the local-stack occupancy gate. */
export function isLocalStackOccupiedError(error: unknown): boolean {
  const text = error instanceof Error ? error.message : String(error ?? "");
  return text.includes(LOCAL_STACK_OCCUPIED);
}
