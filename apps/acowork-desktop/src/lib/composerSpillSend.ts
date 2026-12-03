/**
 * Oversize composer text — the MIDDLEWARE half: write the file, land the
 * reference, hand back what the turn should say.
 *
 * The decision (threshold, name, pointer line) lives in
 * [composerTextSpill](./composerTextSpill.ts); this module only does what the
 * decision implies, so both composers call one function and neither owns a
 * rule. Three facts shape it:
 *
 * 1. **The reference is the existing one.** A spill is not a new attachment
 *    mechanism — it is "save to the workspace, then Add to Chat", so it rides
 *    `attachWorkspaceRef` and the `attached_file` wire arm the agent already
 *    reads with its own tools. The composer's pending-chip list is therefore
 *    the single place a reference lives (`chatSessionStore.attachedContext` on
 *    the Chat surface, `chatStore.attachedContext` on the execution surface).
 * 2. **The absolute path comes from the Runtime.** Only the Runtime knows where
 *    a workspace actually is (`__agent_home__` is its `work_dir`, an additional
 *    workspace is a directory on possibly another drive), so
 *    `POST /workspaces/file` answers with the path it wrote
 *    (`apps/acowork-runtime/src/usecases/workspace_mutation_impl.rs`). Deriving
 *    it here from the tree cache would be a second, weaker opinion.
 * 3. **Fail open.** The human's words are theirs. If the write fails, the
 *    original text is sent unchanged: an oversized message is the bug this
 *    feature softens, losing the message would be a worse one.
 */

import { getGatewayUrl } from "./config";
import { log } from "./logger";
import { attachWorkspaceRef, type AddToChatTarget } from "./addToChat";
import {
  shouldSpillComposerText,
  spillDisplayName,
  spillPointerText,
  spillRelPath,
  spillToastText,
  utf8ByteLength,
} from "./composerTextSpill";
import {
  AGENT_HOME_WORKSPACE_ID,
  resolveSurfaceWorkspaceId,
} from "./workspaceSelection";
import { useChatStore } from "../stores/chatStore";
import { useChatSessionStore } from "../stores/chatSessionStore";
import { useWorkspaceStore } from "../stores/workspaceStore";

/** A refused workspace write, with the status that refused it. */
export class SpillWriteError extends Error {
  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message);
    this.name = "SpillWriteError";
  }
}

export interface WorkspaceTextWrite {
  agentId: string;
  /** Workspace id, or `__agent_home__` for the agent's own directory. */
  workspaceId: string;
  /** Workspace-relative path, forward slashes. */
  relPath: string;
  text: string;
}

/**
 * Create one text file inside a workspace and answer the absolute path the
 * Runtime wrote it at.
 *
 * `POST /workspaces/file` carries `{path, content}`: the Runtime creates the
 * parent directory (that is how `.tmp/` appears) and refuses an existing path
 * with 409 — which is why the salt in `spillRelPath` matters and why this never
 * asks for `overwrite` (an existing spill is somebody's earlier message).
 */
export async function writeWorkspaceText(
  input: WorkspaceTextWrite,
): Promise<string> {
  const base = getGatewayUrl().replace(/\/+$/g, "");
  const params = new URLSearchParams({ path: input.relPath });
  if (input.workspaceId && input.workspaceId !== AGENT_HOME_WORKSPACE_ID) {
    params.set("workspace_id", input.workspaceId);
  }
  const url = `${base}/api/agents/${encodeURIComponent(input.agentId)}/workspaces/file?${params.toString()}`;
  const resp = await fetch(url, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ path: input.relPath, content: input.text }),
  });
  if (!resp.ok) {
    const body = await resp.text().catch(() => "");
    throw new SpillWriteError(body || `HTTP ${resp.status}`, resp.status);
  }
  const entry = (await resp.json().catch(() => ({}))) as {
    absPath?: string;
  };
  if (!entry.absPath) {
    // An older Runtime that does not answer the path: attaching a reference we
    // cannot address would be worse than sending the text — the chip would open
    // nothing and the agent would read a path that is not real.
    throw new SpillWriteError("create answered no absPath", 200);
  }
  return entry.absPath;
}

/**
 * The workspace a composer on this agent should spill into. Reads stores (not
 * hooks) because it is called from a send handler, once per send.
 *
 * `chatDraftWorkspace` is the Chat session's own pick when the caller has it;
 * the rule itself is shared with the workspace panel — see
 * [workspaceSelection](./workspaceSelection.ts).
 */
export function composerSpillWorkspaceId(
  agentId: string,
  chatDraftWorkspace?: string | null,
): string {
  const chat = useChatSessionStore.getState().byAgent[agentId];
  const execSessionId = useChatStore.getState().getActiveSessionId(agentId) ?? null;
  return resolveSurfaceWorkspaceId(
    execSessionId,
    useWorkspaceStore.getState().sessionWorkspaceMap,
    chatDraftWorkspace,
    chat?.mode === "chat",
  );
}

export interface ComposerSpillInput {
  agentId: string;
  /** Workspace the spill lands in — see `composerSpillWorkspaceId`. */
  workspaceId: string;
  /** The composer on screen. `null` (no surface can take a reference) means
   *  there is nothing to attach to, so the text is left alone. */
  target: AddToChatTarget | null;
  /** The text the human was about to send. */
  text: string;
}

export interface ComposerSpillOutcome {
  /** What the turn should carry: the original text, or the pointer line. */
  text: string;
  /** Workspace-relative path of the file that was written, else null. */
  relPath: string | null;
  /** UTF-8 size of the spilled text, else 0 — what the toast names. */
  bytes: number;
  /** The confirmation line for the surface, else null. Composed here so the
   *  caller does no formatting and cannot disagree with the pointer line. */
  toast: string | null;
}

/**
 * Spill `text` to `.tmp/…` and attach it to the composer on screen, or answer
 * the text unchanged when it is under the threshold, when no composer can take
 * a reference, or when the write failed.
 *
 * The caller sends `outcome.text` and shows `outcome.relPath` to the human; it
 * must not re-implement the threshold, and it must not attach anything itself.
 */
export async function spillComposerTextIfOversize(
  input: ComposerSpillInput,
): Promise<ComposerSpillOutcome> {
  const untouched: ComposerSpillOutcome = {
    text: input.text,
    relPath: null,
    bytes: 0,
    toast: null,
  };
  if (!shouldSpillComposerText(input.text)) return untouched;
  if (!input.agentId || !input.target) {
    log.debug("[composerSpill] no attach target, sending the text as typed");
    return untouched;
  }
  const bytes = utf8ByteLength(input.text);
  const relPath = spillRelPath();
  let absPath: string;
  try {
    absPath = await writeWorkspaceText({
      agentId: input.agentId,
      workspaceId: input.workspaceId,
      relPath,
      text: input.text,
    });
  } catch (e) {
    log.warn("[composerSpill] write failed, sending the text as typed:", e);
    return untouched;
  }
  // One writer for a pending reference (both surfaces) — see `lib/addToChat`.
  attachWorkspaceRef(input.target, {
    id: `${input.agentId}:${relPath}`,
    type: "file",
    name: spillDisplayName(relPath),
    absPath,
  });
  return {
    text: spillPointerText(relPath, bytes),
    relPath,
    bytes,
    toast: spillToastText(relPath, bytes),
  };
}