/**
 * A subagent completion notice, as facts — the **data model** of the
 * `subagent_completed` transcript row.
 *
 * The Runtime injects the job's result as a `user` row so the model wakes, and
 * tags it `metadata.type = "subagent_completed"` (design §7). The transcript
 * must never paint that row as a bubble: it is a machine report, and its body
 * is up to 32 KB of result text. This module turns the row into the fields the
 * card needs, so the renderer holds no parsing and the parse is testable
 * without React.
 *
 * The metadata is authoritative; the content markers are the fallback for rows
 * written by a Runtime that predates one of the fields (or for a row restored
 * from a log whose metadata was trimmed).
 */

/** `metadata.type` of the injected subagent completion notice. Mirrors
 *  `META_TYPE_SUBAGENT_COMPLETED` in `acowork-runtime::tools::subagent`. */
export const SUBAGENT_COMPLETED_META_TYPE = "subagent_completed";

/** Terminal states the Runtime can report (`SubagentState::as_str`). */
export type SubagentJobState =
  | "completed"
  | "hard_killed"
  | "cancelled"
  | "failed"
  | "running"
  | "unknown";

const KNOWN_STATES: ReadonlySet<string> = new Set([
  "completed",
  "hard_killed",
  "cancelled",
  "failed",
  "running",
]);

export interface SubagentCompletedFacts {
  jobId: string;
  state: SubagentJobState;
  /** One-line task label (first line of the brief the job was given). */
  task: string;
  model: string;
  turns: number | null;
  spentTokens: number | null;
  /** The result body, marker stripped. Empty only when the notice carried none. */
  result: string;
  /**
   * True when the job did not finish. The card must not read as an answer:
   * a salvaged partial result is worth showing, but never as a completed one.
   */
  incomplete: boolean;
}

const RESULT_MARKER = "--- result ---";

function str(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

function num(value: unknown): number | null {
  if (typeof value === "number" && Number.isFinite(value)) return value;
  if (typeof value === "string" && value.trim() !== "") {
    const n = Number(value);
    return Number.isFinite(n) ? n : null;
  }
  return null;
}

function pick(text: string, re: RegExp): string | undefined {
  return text.match(re)?.[1];
}

function stateOf(raw: string | undefined): SubagentJobState {
  if (!raw) return "unknown";
  return (KNOWN_STATES.has(raw) ? raw : "unknown") as SubagentJobState;
}

export function subagentCompletedFromMeta(
  meta: Record<string, unknown> | undefined,
  content: string,
): SubagentCompletedFacts {
  const text = content ?? "";
  const jobId = str(meta?.job_id) ?? pick(text, /job_id=(\S+)/) ?? "unknown";
  const state = stateOf(str(meta?.state) ?? pick(text, /state=(\S+)/));
  const task = str(meta?.task) ?? pick(text, /^task: (.+)$/m) ?? "";
  const model = str(meta?.model) ?? pick(text, /^model: (.+)$/m) ?? "";
  const turns = num(meta?.turns) ?? num(pick(text, /turns=(\d+)/));
  const spentTokens =
    num(meta?.spent_tokens) ?? num(pick(text, /tokens=(\d+)/));

  // The body starts after the marker; without one, the whole content is the
  // report (nothing is dropped — a notice this module cannot parse is still a
  // notice the reader is entitled to see).
  const idx = text.indexOf(RESULT_MARKER);
  const result = (idx >= 0 ? text.slice(idx + RESULT_MARKER.length) : text).trim();

  return {
    jobId,
    state,
    task,
    model,
    turns,
    spentTokens,
    result,
    incomplete: state !== "completed",
  };
}