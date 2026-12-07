/**
 * What counts as a **part of a user turn** — the one definition.
 *
 * A part is a row that belongs to the user message above it instead of being a
 * message of its own. Two kinds exist today, and they are deliberately parallel
 * (ADR-107):
 *
 * - **attachments** (ADR-046 §2.5) — things the human dragged in;
 * - **references** (`context_ref`, ADR-107) — context the Runtime supplied that
 *   the human did not type, e.g. the chat background a routed turn came from.
 *   Its body is markdown and is rendered as such; the human's own words are not.
 *
 * ## Why this module exists
 *
 * The rule was written twice — a `ATTACHMENT_TYPES` set in the JSONL loader
 * (`chatStore.convertConversationEntry`, deciding whether to keep `metadata` on
 * the message at all) and a set of predicates in the folder
 * (`messageFolder`, deciding whether to fold the row into the user block) — and
 * the two copies drifted the moment a second part type was added: the loader
 * dropped `context_ref`'s metadata, the folder then saw a metadata-less `system`
 * row, and the reference rendered as a full-width system bubble instead of the
 * card. One registry, both consumers.
 *
 * Both predicates are supplied because the two consumers hold different data:
 * the loader has `(role, metadata)` off the wire, the folder and renderers have
 * a `ChatMessage`.
 */
import type { ChatMessage } from "../../lib/types";
import {
  DELIVERABLES_META_TYPE,
  REVOCATIONS_META_TYPE,
  isDeliverablesRow,
  isRevocationsRow,
} from "../../lib/deliverableFiles";
import { SUBAGENT_COMPLETED_META_TYPE } from "../../lib/subagentJobFacts";

/** `metadata.type` of an attachment entry (ADR-046 §2.5) — the backend
 *  `AttachmentMeta` serde tag. */
export const ATTACHMENT_META_TYPES: ReadonlySet<string> = new Set([
  "file_upload",
  "image_upload",
  "attached_file",
  "attached_selection",
  "attached_folder",
]);

/** `metadata.type` of a reference entry (ADR-107) — the backend
 *  `MessagePartMeta` serde tag. */
export const MESSAGE_REF_META_TYPES: ReadonlySet<string> = new Set(["context_ref"]);

/**
 * Rows whose metadata the loader must keep even though they do **not** fold
 * into the user turn above them.
 *
 * The deliverables row (ADR-119) belongs to the *assistant's* answer: its
 * metadata is the entire content of the row (the files a turn produced), so
 * dropping it leaves a blank system bubble. But it must not join
 * [`isUserTurnPart`], or the thumbnails would fold under the human's words.
 * Hence two sets: "keep the metadata" and "folds into the user turn" are
 * different questions, and this is the first row that answers them
 * differently.
 */
export const STANDALONE_META_TYPES: ReadonlySet<string> = new Set([
  DELIVERABLES_META_TYPE,
  // Keep metadata so deriveDeliverables can subtract revoked coordinates;
  // the row itself is consumed (not rendered) by that derivation.
  REVOCATIONS_META_TYPE,
]);

/** Loader-side predicate: does this entry's metadata mark it as a turn part?
 *
 *  Callers use it for the narrower question it answers first — "is this row's
 *  metadata worth keeping on the message at all" — because a part's metadata is
 *  the only thing that tells the renderer which slot the row belongs in. */
export function isTurnPartMeta(
  role: string | undefined,
  meta: Record<string, unknown> | undefined | null,
): boolean {
  if (role !== "system" || !meta) return false;
  const metaType = meta.type;
  if (typeof metaType !== "string") return false;
  return (
    ATTACHMENT_META_TYPES.has(metaType) ||
    MESSAGE_REF_META_TYPES.has(metaType) ||
    STANDALONE_META_TYPES.has(metaType)
  );
}

/** Check if a message is an attachment entry (ADR-046 §2.5). */
export function isAttachmentPart(msg: ChatMessage): boolean {
  if (msg.type !== "system") return false;
  const metaType = msg.metadata?.type as string | undefined;
  return metaType !== undefined && ATTACHMENT_META_TYPES.has(metaType);
}

/** Check if a message is a reference entry (ADR-107). */
export function isMessageRefPart(msg: ChatMessage): boolean {
  if (msg.type !== "system") return false;
  const metaType = msg.metadata?.type as string | undefined;
  return metaType !== undefined && MESSAGE_REF_META_TYPES.has(metaType);
}

/** Check if a message is the turn's deliverables row (ADR-119).
 *
 *  Loader-side predicate only — it says "keep this row's metadata", never
 *  "fold this row into the user turn". */
export function isStandalonePart(msg: ChatMessage): boolean {
  if (msg.type !== "system") return false;
  const metaType = msg.metadata?.type as string | undefined;
  return metaType !== undefined && STANDALONE_META_TYPES.has(metaType);
}

/** Any row that folds into the user turn above it. */
export function isUserTurnPart(msg: ChatMessage): boolean {
  return isAttachmentPart(msg) || isMessageRefPart(msg);
}

// ── explore rows (t-01412679) ────────────────────────────────────────────
//
// Two predicates, deliberately distinct:
//
//  - `isExploreRunRow` — the rows that FOLD into one explore block. This is the
//    frontend half of a cross-process contract: the Runtime's `groups=stub`
//    projection collapses exactly this set (`conversation.rs::is_explore_entry`,
//    recorded in docs/protocols/{zh,en}/http.md §5.2.1). Change one side and the
//    other must change with it, or a page ships a run the folder cannot fold.
//  - `isExploreBlockRow` — anything RENDERED inside an explore block, i.e. the
//    above plus `explore_stub` (a run the server already folded). Use this for
//    "is this row's block an explore block?" questions (window boundary
//    alignment, locate), never for folding.

/** Roles that fold into one `explore_group` block. */
export function isExploreRunRow(type: string | undefined | null): boolean {
  return type === "thought" || type === "tool_call" || type === "tool_result";
}

/** Any row whose block is an explore block (raw run row, or a server stub). */
export function isExploreBlockRow(type: string | undefined | null): boolean {
  return isExploreRunRow(type) || type === "explore_stub";
}

/** `metadata.type` values of a background-job completion notice. Two kinds,
 *  one anatomy: the job ran away from the turn that started it and reports
 *  back later. ADR-126 is the shell job; the subagent notice is its
 *  counterpart (subagent-async-task design §7). */
export const JOB_COMPLETION_META_TYPES: ReadonlySet<string> = new Set([
  "shell_job_completed",
  SUBAGENT_COMPLETED_META_TYPE,
]);

/** A background-job completion notice — attaches to the preceding
 *  explore_group in the folder (rendered inside the Explore chip), not as its
 *  own transcript row. One predicate for both kinds: the fold rule is about
 *  "a job reported back into the run that started it", not about which job. */
export function isJobCompletionRow(msg: {
  type?: string | null;
  metadata?: Record<string, unknown> | null;
}): boolean {
  return (
    msg.type === "system" &&
    msg.metadata != null &&
    JOB_COMPLETION_META_TYPES.has(msg.metadata.type as string)
  );
}

/** The subagent kind, for choosing the card without re-reading the metadata. */
export function isSubagentCompletedRow(msg: {
  type?: string | null;
  metadata?: Record<string, unknown> | null;
}): boolean {
  return (
    msg.type === "system" &&
    msg.metadata != null &&
    msg.metadata.type === SUBAGENT_COMPLETED_META_TYPE
  );
}

/**
 * How many entries a set of explore rows RENDERS as: one per thought, one per
 * tool invocation. A `tool_result` renders inside its call (see
 * `buildPairedItems`), so it adds no entry of its own.
 *
 * The same accounting as the Runtime's stub `steps` counter
 * (`conversation.rs::collapse_explore_runs`), and both are ADDITIVE over the
 * pieces of a run: that is what lets a collapsed chip, an expanded block, and a
 * block fused from several page-clipped stubs all read the same number.
 * Deliberately NOT `rawCount` — counting rows made a tool-heavy run read ~2×
 * its real size and drop by half the moment the reader expanded it.
 */
export function countExploreSteps(
  rows: readonly { type: string | undefined | null }[],
): number {
  let steps = 0;
  for (const row of rows) {
    if (row.type === "thought" || row.type === "tool_call") steps += 1;
  }
  return steps;
}

/**
 * A transcript row that draws NOTHING — the one definition, read by both the
 * renderer and the height estimator.
 *
 * Two rows: the deliverables banner (ADR-119 — it waits for idle so it cannot
 * list a file the survivorship sweep may still delete) and a survivorship
 * revocation row (its fact is consumed by `deriveDeliverables`).
 *
 * Why one definition and not two: the two used to disagree. The renderer
 * returned null for the mid-turn banner, the estimator still reserved a
 * deliverables row's height for it, and that height could never be measured
 * back — a row that draws nothing is 0px tall, and `measureIfSized` refuses to
 * report 0px. The reservation stayed in the scroll content as a blank between
 * the last visible row and the phase line for as long as the turn ran.
 */
export function rowDrawsNothing(
  head: { type?: string; metadata?: Record<string, unknown> } | undefined,
  isLastRow: boolean,
  sending: boolean,
): boolean {
  if (!head) return false;
  if (isRevocationsRow(head)) return true;
  return sending && isLastRow && isDeliverablesRow(head);
}
