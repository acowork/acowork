/**
 * Oversize composer text — the POLICY half (no IO, no stores).
 *
 * A composer hands its whole text to the turn, and the turn hands it to the
 * model. Past a few KiB of pasted code or logs that single message costs more
 * context than the rest of the conversation, and the turn is lost — the fact
 * behind "输入大量文本会撑爆上下文". The remedy is not truncation (the human's
 * words are the work) but relocation: the text becomes a workspace FILE and
 * the turn carries a reference to it, exactly the shape "Add to Chat" already
 * produces (`attached_file`), which the agent reads with its own tools.
 *
 * This module owns only the decision and the naming, so it is testable without
 * React, a store or a Gateway: the threshold, the byte measure, where the file
 * goes, and the line the turn says instead of the wall of text. The write and
 * the attach live in `composerSpillSend.ts`.
 */

import i18n from "../i18n";
import { formatFileSize } from "./fileSize";

/**
 * 3 KiB of UTF-8. Small enough that any typed instruction stays inline, and
 * large enough that ordinary pastes (~1 KiB, the old threshold) still go as a
 * message; anything above it is pasted material the model can afford to read
 * from disk — and reading it is cheap only if it is a file it can page, not a
 * message it must swallow whole.
 */
export const COMPOSER_TEXT_SPILL_THRESHOLD_BYTES = 3 * 1024;

/** Where a spill lands inside the workspace: scratch space, out of the way. */
export const COMPOSER_SPILL_DIR = ".tmp";

/** Extension of a spill file. The text is prose/code the human typed, so the
 *  editor and the agent both read it best as markdown. */
const COMPOSER_SPILL_EXT = "md";

/** UTF-8 byte length — the same measure the wire and the context budget use.
 *  `String.length` would let 3-byte CJK through at a third of the real cost. */
export function utf8ByteLength(text: string): number {
  return new TextEncoder().encode(text).length;
}

/** Is this composer text too large to ride a message? */
export function shouldSpillComposerText(text: string): boolean {
  return utf8ByteLength(text) > COMPOSER_TEXT_SPILL_THRESHOLD_BYTES;
}

function pad2(n: number): string {
  return n < 10 ? `0${n}` : String(n);
}

/** Filesystem-safe, monotonically named spill file name:
 *  `chat-input-20261203-181500-a1b2c3.md`.
 *
 *  The timestamp is local time (the human's clock, matching every other file
 *  the app names) and the salt keeps two sends inside one second apart — a
 *  collision would silently overwrite an earlier message's file. */
export function spillFileName(now: Date = new Date(), salt?: string): string {
  const stamp =
    `${now.getFullYear()}${pad2(now.getMonth() + 1)}${pad2(now.getDate())}` +
    `-${pad2(now.getHours())}${pad2(now.getMinutes())}${pad2(now.getSeconds())}`;
  const suffix = salt ?? defaultSalt();
  return `chat-input-${stamp}-${suffix}.${COMPOSER_SPILL_EXT}`;
}

function defaultSalt(): string {
  const uuid =
    typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
      ? crypto.randomUUID()
      : Math.random().toString(16).slice(2);
  return uuid.replace(/-/g, "").slice(0, 6);
}

/** Workspace-relative path a spill lands at (forward slashes — the wire and
 *  every workspace tool address paths this way). */
export function spillRelPath(now: Date = new Date(), salt?: string): string {
  return `${COMPOSER_SPILL_DIR}/${spillFileName(now, salt)}`;
}

/** Display name of a spill (the chip label and the reference's `name`). */
export function spillDisplayName(relPath: string): string {
  return relPath.split("/").pop() || relPath;
}

/**
 * What the turn says instead of the spilled text.
 *
 * It has two readers and must serve both: the human, who needs to know their
 * paste did not vanish and where it went, and the model, which must understand
 * that reading that file IS the task. Phrased as the instruction, never as a
 * bare path — a message that only names a file gets answered with a question
 * about it.
 */
export function spillPointerText(relPath: string, bytes: number): string {
  return i18n.t("composer.oversize.spilled", {
    path: relPath,
    size: formatFileSize(bytes) ?? `${bytes} B`,
  });
}

/** The confirmation the surface shows the moment the send left with a spilled
 *  message. Same facts as the pointer line, one line shorter — the transcript
 *  keeps the full sentence. */
export function spillToastText(relPath: string, bytes: number): string {
  return i18n.t("composer.oversize.toast", {
    path: relPath,
    size: formatFileSize(bytes) ?? `${bytes} B`,
  });
}