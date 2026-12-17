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

/** Read-only state; never touches the bundled binary. */
export function fetchLocalNodeStatus(): Promise<LocalNodeStatus> {
  return invoke<LocalNodeStatus>("local_node_status");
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
 */
export function createLocalNode(opts: { silent?: boolean } = {}): Promise<CreateLocalNodeResult> {
  // The Rust command takes `silent: Option<bool>`; an absent argument is the
  // ordinary (enrolling) call, which is what most callers want.
  return opts.silent
    ? invoke<CreateLocalNodeResult>("create_local_node", { silent: true })
    : invoke<CreateLocalNodeResult>("create_local_node");
}
