/**
 * Message authorship, desktop side — the same question the Runtime answers with
 * `acowork_core::message_origin`, asked of a wire row.
 *
 * A runtime notice (a shell-job completion, a budget warning) reaches the model
 * as a `user` row, because providers reject non-first `system` messages: the
 * wake path and the authorship are two different facts. The row carries its
 * authorship in `metadata.name`, both in the JSONL entry and on the live
 * `record_complete` event (the Runtime mirrors the row metadata there).
 *
 * The transcript used to decide this by *kind* (`metadata.type ===
 * "shell_job_completed"`), which worked only because shell completions were the
 * one notice kind that existed: the next kind would have painted as a human
 * bubble, with the human's sender name on it. Ask about authorship instead, and
 * let `metadata.type` keep deciding which card renders.
 */

/** `metadata.name` value marking a row the Runtime wrote to wake or steer the model. */
export const INJECTED_NOTICE_NAME = "system";

export interface WireAuthorshipRow {
  /** Wire role (`"user"`, `"assistant"`, …) or the mapped `ChatMessage.type`. */
  role?: string | null;
  type?: string | null;
  metadata?: Record<string, unknown> | null;
}

/**
 * True when this row is a runtime notice wearing the `user` role — never human
 * speech, never a turn boundary, never a human sender.
 *
 * Role is required to be `user` for the same reason the Runtime requires it: a
 * `system`-role row is a *part* of a turn (attachment, context ref, identity),
 * a different fact whose encoding is the role itself.
 */
export function isInjectedNoticeRow(row: WireAuthorshipRow): boolean {
  const role = row.role ?? row.type;
  if (role !== "user") return false;
  return row.metadata?.name === INJECTED_NOTICE_NAME;
}