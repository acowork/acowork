/**
 * In-memory composer drafts keyed by session id.
 *
 * Leaving a session (switch bot / switch tab / remount the pane) used to
 * throw away whatever was typed. The surfaces own their React state, but the
 * cache outlives the instance so coming back restores text, finished
 * attachments, and (for exec) the pending skill chip.
 *
 * Not durable across process restart — upload tokens and in-flight bytes
 * cannot round-trip anyway. Mid-upload chips are dropped on purpose: a
 * half-finished transfer has nothing to resume from once the component is gone.
 */
import type { PendingAttachedItem, SkillListEntry } from "./types";
import type { ChatAttachmentMeta } from "../stores/chatSessionStore";

/** Exec (ChatPanel) composer snapshot. */
export interface ExecComposerDraft {
  text: string;
  attachments: PendingAttachedItem[];
  activeSkill: SkillListEntry | null;
}

/** Chat-surface / group composer snapshot (uploaded file metas only). */
export interface ChatComposerDraft {
  text: string;
  attachments: ChatAttachmentMeta[];
}

const execDrafts = new Map<string, ExecComposerDraft>();
const chatDrafts = new Map<string, ChatComposerDraft>();

/**
 * Keep only finished uploads.
 *
 * `localUrl` from `convertFileSrc` (asset protocol) is kept — that is what
 * the composer thumbnail paints, and dropping it left a broken-image icon
 * after a session switch. `data:` URLs are stripped (they bloat the cache;
 * the uploaded `documentId` can rehydrate a thumb via `fetchAgentFileBlob`).
 * Transfer tokens are dropped — they only name an in-flight cancel.
 */
export function stashPendingAttachments(
  items: PendingAttachedItem[],
): PendingAttachedItem[] {
  const out: PendingAttachedItem[] = [];
  for (const p of items) {
    if (p.status !== "success" || !p.item) continue;
    const localUrl =
      p.localUrl && !p.localUrl.startsWith("data:") ? p.localUrl : undefined;
    out.push({
      tempId: p.tempId,
      status: "success",
      item: p.item,
      filename: p.filename,
      sizeBytes: p.sizeBytes,
      ...(localUrl ? { localUrl } : {}),
    });
  }
  return out;
}

function isEmptyExec(d: ExecComposerDraft): boolean {
  return (
    d.text.trim().length === 0 &&
    d.attachments.length === 0 &&
    d.activeSkill == null
  );
}

function isEmptyChat(d: ChatComposerDraft): boolean {
  return d.text.trim().length === 0 && d.attachments.length === 0;
}

export function putExecComposerDraft(
  sessionId: string,
  draft: ExecComposerDraft,
): void {
  const next: ExecComposerDraft = {
    text: draft.text,
    attachments: stashPendingAttachments(draft.attachments),
    activeSkill: draft.activeSkill,
  };
  if (isEmptyExec(next)) {
    execDrafts.delete(sessionId);
    return;
  }
  execDrafts.set(sessionId, next);
}

export function getExecComposerDraft(
  sessionId: string,
): ExecComposerDraft | undefined {
  return execDrafts.get(sessionId);
}

export function clearExecComposerDraft(sessionId: string): void {
  execDrafts.delete(sessionId);
}

export function putChatComposerDraft(
  sessionId: string,
  draft: ChatComposerDraft,
): void {
  const next: ChatComposerDraft = {
    text: draft.text,
    attachments: draft.attachments.slice(),
  };
  if (isEmptyChat(next)) {
    chatDrafts.delete(sessionId);
    return;
  }
  chatDrafts.set(sessionId, next);
}

export function getChatComposerDraft(
  sessionId: string,
): ChatComposerDraft | undefined {
  return chatDrafts.get(sessionId);
}

export function clearChatComposerDraft(sessionId: string): void {
  chatDrafts.delete(sessionId);
}

/** Test / logout helper — drop every parked draft. */
export function clearAllComposerDrafts(): void {
  execDrafts.clear();
  chatDrafts.clear();
}
