import React, { useState, useRef, useEffect, useCallback, useMemo } from "react";
import { ChevronRight, ChevronDown, Search, Wrench, Terminal, Check, X, Square } from "lucide-react";
import type { ChatMessage, ExploreStubMeta, ToolApprovalNeededEvent } from "../../lib/types";
import { ThinkBlock } from "./ThinkBlock";
import { countExploreSteps, isShellJobCompletedRow } from "./messageParts";
import { useTranslation } from "../../i18n/useTranslation";
import { cardButtonAccent, cardButtonNeutral } from "../../lib/ui-styles";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import { VisualCanvasCard } from "./VisualCanvasCard";
import { findVisualCanvasRelPath, visualCanvasShotSeq } from "../editor/visualCanvas";
import {
  ShellJobCompletedCard,
  shellJobCompletedFromMeta,
} from "./ShellJobCompletedCard";
import { useAgentStore } from "../../stores/agentStore";
import { useChatStore } from "../../stores/chatStore";
import {
  parseInProcessSubagentResult,
  parseSubagentTargetFromCall,
  subagentStatusLabel,
  useSubagentCapsuleStore,
  type SubagentLiveStatus,
} from "../../stores/subagentCapsuleStore";
import { getProcessingPhase } from "../../lib/types";

interface ExploreBlockProps {
  items: ChatMessage[];
  isStreaming: boolean;
  /** Map of tool_call_id → approval event for precise matching with tool call items. */
  pendingApproval?: Record<string, ToolApprovalNeededEvent> | null;
  currentSessionId?: string | null;
  onApprove?: (action: "allow" | "deny", approval: ToolApprovalNeededEvent) => void;
  /** ADR-045: Cancel a single in-flight tool execution. */
  onCancelTool?: (toolCallId: string) => void;
  /** ADR-045: Per-tool progress heartbeat state, keyed by tool_call_id. */
  toolProgress?: Record<string, { elapsedMs: number; timeoutMs: number }>;
  /** True when this run is SETTLED — the Runtime has seen the row that closes
   *  it (`MessageBlock.open` is false). Drives the chip's label: a settled run
   *  reads "已探索", a still-growing one reads "正在探索…".
   *
   *  The name says settled, not "a reply follows me", because those are
   *  different facts and conflating them is what produced the reported double
   *  chip: the last block of a window has no reply after it whether or not it is
   *  finished, and a block followed by another chip is finished whether or not
   *  anything else loaded. */
  settled?: boolean;
  /** Live thinking state from the store.  When `isThinking=true` AND the
   *  thought message has not yet been loaded into `items[]` (i.e. HTTP
   *  refresh hasn't completed), a lightweight live ThinkBlock is rendered
   *  at the top of the expanded view so the user sees real-time progress
   *  inside the explore block — not floating outside as a duplicate. */
  isThinking?: boolean;
  thinkingContent?: string;
  thinkingStartTime?: number | null;
  /**
   * ADR-050: true iff at least one item in this block originated from the
   * adapter's liveBuffer (streaming preview).  When `isLive=true`, the
   * live thought from `liveBuffer.thinkingStream` is already folded into
   * `items[]` by the adapter - so the `liveThoughtNotYetLoaded` ThinkBlock
   * must NOT render (it would duplicate the PairedExploreItem that already
   * renders the same thought).  When `isLive=false` (user scrolled away
   * from the tail, liveBuffer entries are excluded from blocks), the live
   * ThinkBlock is the only way to show the streaming preview.
   */
  isLive?: boolean;
  /**
   * t-01412679: set when this block was folded from an explore-STUB row —
   * the collapsed header renders from this metadata (`rawCount`, `tools`)
   * and the run's raw rows are fetched lazily on first expand.
   */
  stub?: ExploreStubMeta;
  /** The fetched raw rows (from the store's `exploreDetails` cache, keyed by
   *  the stub id). When present, a stub block renders them exactly like a raw
   *  run; while absent the block is LAZY and renders its metadata header. The
   *  cache is the single source of the lazy state — `MessageBlock.lazy` is the
   *  folder's "this block has no rows" flag, not a second copy of it. */
  details?: ChatMessage[];
  /** Request the detail rows for this stub (idempotent, in-flight deduped).
   *  Called on first expand and on locate-inside auto-expand. */
  onFetchDetail?: () => void;
  /** A locate hit landed inside this lazy block — open it once. */
  autoExpand?: boolean;
  /** The last detail fetch failed; the block offers a retry instead of
   *  pretending the rows are still on their way. */
  detailError?: boolean;
}

const SHELL_TOOLS = ["bash", "powershell", "shell"];

/** Font size for ExploreBlock content: 90% of app font size */
const EXPLORE_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.9)";
/** Font size for detail panels (params/result): 80% of app font size */
const EXPLORE_DETAIL_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.8)";

/**
 * The one-line row text is clipped by CSS (`truncate` on the row's span), not
 * here — see `summarizeToolCall`. This is only the guard the DOM needs: fold
 * the whitespace so a multi-line argument stays on one line, and cap the
 * string at a length no window can draw, so a pathological argument cannot
 * hide 100 KB of text in every row of an expanded block.
 */
const SUMMARY_MAX_CHARS = 500;

function clipSummary(s: string): string {
  const collapsed = s.replace(/\s+/g, " ").trim();
  return collapsed.length > SUMMARY_MAX_CHARS
    ? `${collapsed.slice(0, SUMMARY_MAX_CHARS)}…`
    : collapsed;
}

function isShellTool(name: string): boolean {
  return SHELL_TOOLS.includes(name);
}
/** Format milliseconds as M:SS or H:MM:SS for the heartbeat timer. */
function formatDuration(ms: number): string {
  const totalSec = Math.floor(ms / 1000);
  const h = Math.floor(totalSec / 3600);
  const m = Math.floor((totalSec % 3600) / 60);
  const s = totalSec % 60;
  const mm = m.toString().padStart(h > 0 ? 2 : 1, "0");
  const ss = s.toString().padStart(2, "0");
  return h > 0 ? `${h}:${mm}:${ss}` : `${mm}:${ss}`;
}


/**
 * Build the one-line summary that appears right of a tool name in the
 * ExploreBlock chip, e.g. `file_read  src/foo.rs (L1-L50)`.
 *
 * The summary is the row's TEXT, not its layout: the row's span carries
 * `min-w-0 flex-1 truncate`, so the clipping to the width actually left over
 * after the icon, the tool label and the status column is CSS's job. Cutting
 * the string here at a fixed character count truncated rows that had room to
 * spare (a `sed -n 140,240p apps/…` line gave up at 60 characters while the
 * row still had half its width empty), and a character count is not a width
 * anyway — it depends on the font size and on how much of the row the label
 * took. What is left here is only the guard the DOM needs: whitespace is
 * folded so a multi-line command stays one line, and the string is capped at
 * a size no window can render, so a pathological payload (a heredoc script
 * in `command`) does not put 100 KB of hidden text in every row.
 *
 * Per-tool rules — derived from the Rust builtin schemas under
 * `core/acowork-runtime/src/tools/builtin/*.rs`:
 *  - shell              : command (whitespace folded, clipped at SUMMARY_MAX_CHARS)
 *  - file_read          : path (L{offset}–…, limit=N) — legacy start_line/end_line still rendered
 *  - file_write         : path [mode=append]
 *  - file_edit          : path (N chars)  — new_string, legacy new_text
 *  - doc_reader         : path [P{a}-{b}]   (pages/sheets/slides)
 *  - http_request       : METHOD url
 *  - web_fetch          : url
 *  - content_search     : pattern [in path]  [(N matches|no matches)]
 *  - glob_search        : pattern [in path]  [(N files|no matches)]
 *  - memory_recall      : query (N hits)
 *  - memory_store       : <content, truncated> (category)
 *  - rag_query          : query (top_k)
 *  - intent_send        : target → action
 *  - ask_user_question  : <question, truncated>
 *  - todo_write         : N items (M done)
 *  - self_evolve        : action + that action's own target (ADR-124)
 *  - codebase           : action [language] [file:Lline]
 *  - other (MCP/external): no special handling — falls through to first field
 *    (exception: the hosted memory MCP, ADR-101 — its two tools keep their
 *    cards via the explicit `mcp_memory__*` cases below)
 */
export function summarizeToolCall(
  toolName: string,
  params: Record<string, unknown>,
  result?: ChatMessage,
  isShell = false,
): string {
  const asString = (v: unknown): string => (typeof v === "string" ? v : "");

  // Helper: extract "Total: N" footer from a tool result.
  const extractTotal = (re: RegExp, emptyMatch: string): string | null => {
    if (!result) return null;
    const m = result.content.match(re);
    if (m) return m[1];
    if (/no matches found|no files matched/i.test(result.content)) return emptyMatch;
    return null;
  };

  if (isShell) {
    return clipSummary(asString(params.command));
  }

  switch (toolName) {
    case "file_read": {
      const path = asString(params.path);
      const offset = params.offset as number | undefined;
      const limit = params.limit as number | undefined;
      // Legacy start_line/end_line: keep rendering historical tool_call rows.
      const sl = params.start_line as number | undefined;
      const el = params.end_line as number | undefined;
      if (offset != null || limit != null) {
        const start = offset ?? 1;
        if (limit != null) {
          return `${path} (L${start}–L${start + Math.max(limit, 1) - 1})`;
        }
        return `${path} (L${start}–…)`;
      }
      return sl != null || el != null
        ? `${path} (L${sl ?? "?"}–L${el ?? "?"})`
        : path;
    }
    case "file_write": {
      const path = asString(params.path);
      const mode = asString(params.mode);
      return mode && mode !== "overwrite" ? `${path} [${mode}]` : path;
    }
    case "file_edit": {
      const path = asString(params.path);
      const newText =
        asString(params.new_string) || asString(params.new_text);
      const sz = newText.length;
      return sz > 0 ? `${path} (${sz} chars)` : path;
    }
    case "doc_reader": {
      const path = asString(params.path);
      const sp = params.start_page as number | undefined;
      const ep = params.end_page as number | undefined;
      return sp != null || ep != null
        ? `${path} [P${sp ?? "?"}–${ep ?? "?"}]`
        : path;
    }
    case "http_request": {
      const method = asString(params.method) || "GET";
      const url = asString(params.url);
      return url ? `${method} ${url}` : "";
    }
    case "web_fetch":
      return asString(params.url);
    case "content_search": {
      let s = asString(params.pattern);
      const path = asString(params.path);
      if (path) s += ` in ${path}`;
      const total = extractTotal(/Total:\s*(\d+)\b/i, "no matches");
      return total ? `${s} (${total})` : s;
    }
    case "glob_search": {
      let s = asString(params.pattern);
      const path = asString(params.path);
      if (path) s += ` in ${path}`;
      const total = extractTotal(/Total:\s*(\d+)\s*files/i, "no matches");
      return total ? `${s} (${total})` : s;
    }
    case "memory_recall":
    case "mcp_memory__memory_recall": {
      const q = asString(params.query);
      const total = extractTotal(/Found\s+(\d+)|Total:\s*(\d+)/i, "0 hits");
      // Note: regex may put capture in group 1 OR 2; pick whichever matched.
      if (total) {
        const n = (result?.content.match(/Found\s+(\d+)|Total:\s*(\d+)/i) ?? [])[1]
          || (result?.content.match(/Found\s+(\d+)|Total:\s*(\d+)/i) ?? [])[2];
        return q ? `${q} (${n || total})` : `(recall) (${n || total})`;
      }
      return q || "(recall)";
    }
    case "memory_store":
    case "mcp_memory__memory_store": {
      const content = clipSummary(asString(params.content));
      const category = asString(params.category);
      return category ? `${content} (${category})` : content;
    }
    case "rag_query": {
      const q = asString(params.query);
      const k = params.top_k as number | undefined;
      return k != null ? `${q} (top ${k})` : q;
    }
    case "intent_send": {
      const target = asString(params.target);
      const action = asString(params.action);
      return target && action ? `${target} → ${action}` : target || action;
    }
    case "ask_user_question": {
      const q = clipSummary(asString(params.question));
      const opts = Array.isArray(params.options) ? params.options.length : 0;
      return opts > 0 ? `${q} (${opts} options)` : q;
    }
    case "todo_write": {
      const todos = params.todos;
      if (Array.isArray(todos)) {
        const total = todos.length;
        const completed = todos.filter(
          (t) => t && typeof t === "object" && (t as { status?: unknown }).status === "completed",
        ).length;
        return `${total} ${total === 1 ? "item" : "items"}${completed > 0 ? ` (${completed} done)` : ""}`;
      }
      return "";
    }
    case "self_evolve": {
      // ADR-124: one tool, six actions — the row names the action and the one
      // fact that identifies it (a name, a query, or a spec's name), never the
      // raw arguments. Writes and `find` alike; the label above already says
      // whether the call is still running.
      const action = asString(params.action);
      const name = clipSummary(asString(params.name));
      const specName = clipSummary(
        asString((params.spec as { name?: unknown } | undefined)?.name),
      );
      switch (action) {
        case "rename":
          return name ? `Rename → ${name}` : "Rename";
        case "find": {
          const query = clipSummary(asString(params.query));
          const kind = asString(params.kind);
          const scope = kind === "mcp" ? " MCP" : kind === "skill" ? " skill" : "";
          return query ? `Find${scope}: ${query}` : "Find";
        }
        case "install_mcp": {
          const target = name || specName;
          return target ? `Install MCP ${target}` : "Install MCP";
        }
        case "uninstall_mcp":
          return name ? `Uninstall MCP ${name}` : "Uninstall MCP";
        case "install_skill": {
          const target = name || clipSummary(asString(params.path));
          return target ? `Install skill ${target}` : "Install skill";
        }
        case "uninstall_skill":
          return name ? `Uninstall skill ${name}` : "Uninstall skill";
        default:
          // An action this build does not know — show it rather than nothing.
          return action;
      }
    }
    case "codebase": {
      const action = asString(params.action) || "?";
      const file = asString(params.file);
      const line = params.line as number | undefined;
      const char = params.character as number | undefined;
      if (file && line != null) {
        return `${action} ${file}:${line}${char != null ? `:${char}` : ""}`;
      }
      const q = asString(params.query);
      return q ? `${action} "${clipSummary(q)}"` : action;
    }
    default: {
      // Fallback: pick the first non-empty string field by name preference.
      for (const key of ["path", "pattern", "query", "url", "name", "command", "target"]) {
        const v = asString(params[key]);
        if (v) return v;
      }
      // Last resort: first key + a safe, type-aware value preview.
      const entries = Object.entries(params);
      if (entries.length === 0) return "";
      const [key, value] = entries[0];
      let preview: string;
      if (typeof value === "string") preview = value;
      else if (typeof value === "number" || typeof value === "boolean") preview = String(value);
      else if (Array.isArray(value)) preview = `[${value.length}]`;
      else if (value && typeof value === "object") preview = "{…}";
      else preview = String(value);
      return `${key}: ${clipSummary(preview)}`;
    }
  }
}

/** Check if a specific approval event belongs to the current session.
 *  If session_id is absent (old Runtime), assume it matches (backward compat). */
export function approvalMatchesSession(
  approval: ToolApprovalNeededEvent,
  currentSessionId?: string | null,
): boolean {
  if (approval.session_id === undefined || approval.session_id === null) return true;
  return approval.session_id === currentSessionId;
}

/**
 * ExploreBlock: aggregates consecutive think + tool_call + tool_result
 * messages into a single collapsible block with full rendering inside.
 *
 * - Default: FOLDED (2026-11-11). The block is a summary line, not the
 *   transcript's body — the reader opens it when they want the work detail.
 *   This mirrors ADR-106's 2026-11-10 revision, which folded the chat-side
 *   execution block by default and retired the "auto-expand the newest work"
 *   state machine for the same reason.
 * - Collapsed: "Exploring... (N steps)" + chevron.
 * - Expanded: max-height 288px container with ThinkBlock and ToolCallItem.
 * - Streaming: auto-scrolls to bottom while expanded.
 * - Open (auto): a PENDING TOOL AUTHORIZATION opens the block — a control
 *   hidden behind a fold is not answerable (ADR-106 D8, same rule the
 *   execution block follows for an unanswered card). When the decision
 *   lands, the block folds itself again: the question is settled and the
 *   answer bubble is what the reader wants back.
 * - Open (manual): the reader may open it at any time; the fold stays open
 *   until they close it (or an authorization opens it and later closes it).
 */
export const ExploreBlock = React.memo(function ExploreBlock({ items, isStreaming, pendingApproval, currentSessionId, onApprove, settled, onCancelTool, toolProgress, isThinking, thinkingContent, thinkingStartTime, isLive, stub, details, onFetchDetail, autoExpand, detailError }: ExploreBlockProps) {
  const { t } = useTranslation();
  // Folded by default. `settled` no longer decides the resting shape — the
  // reader opens the block when they want the detail.
  const [expanded, setExpanded] = useState(false);
  const contentRef = useRef<HTMLDivElement>(null);

  // Auto-scroll to bottom when expanded and new items arrive
  useEffect(() => {
    if (expanded && contentRef.current) {
      contentRef.current.scrollTop = contentRef.current.scrollHeight;
    }
  }, [expanded, items, thinkingContent]);

  // t-01412679: a stub block whose detail rows have arrived renders them
  // exactly like a raw run; one whose details are still missing (or never
  // fetched) renders its metadata header only — plus whatever RAW rows of the
  // same run the window did deliver (the trailing run of a page that touches
  // the log end is never collapsed, so a block can hold both).
  const isLazyStub = !!stub && !details;
  // The union, deduped by row id: `details` covers the stub's span, `items`
  // holds whatever RAW rows of the same run the window delivered (a fused
  // block carries the run's live head or tail next to the stub). Those raw
  // rows can already sit inside the fetched span, so concatenating blindly
  // would paint them twice; `details` wins and the leftovers keep their
  // coordinate order after it.
  // A block is one record in one of two shapes — its raw rows, or a stub whose
  // rows arrive here on expand — never both (the Runtime pages by record, so a
  // stub never coexists with the rows it covers). Hence a plain choice, and no
  // merge to get wrong.
  // ADR-126 completions are folded onto `items` by messageFolder. Lazy-stub
  // expand swaps in `details` for the run rows — those fetches never include
  // the completion notice, so completions MUST stay sourced from `items` or
  // the capsule vanishes the moment the reader opens the chip.
  const completionItems = useMemo(
    () => items.filter(isShellJobCompletedRow),
    [items],
  );
  const effectiveItems = useMemo(
    () => (details ?? items).filter((m) => !isShellJobCompletedRow(m)),
    [details, items],
  );

  // Locate hit inside a collapsed block = the reader asked for that row:
  // open and fetch without waiting for a click.
  useEffect(() => {
    if (autoExpand && stub && !details) {
      setExpanded(true);
      onFetchDetail?.();
    }
    // One-shot: `autoExpand` is set by the locate effect and the fetch is
    // idempotent, so re-runs are harmless; deliberately not re-firing on
    // every metadata re-render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [autoExpand, stub?.start]);

  // Memoized: the pending-authorization set below reads it, and a fresh
  // array identity every render would make that set recompute (and the
  // fold effect re-fire) on renders that changed nothing about the block.
  const pairedItems = useMemo(() => buildPairedItems(effectiveItems), [effectiveItems]);
  // A collapsed stub has no rows to count — the header reads the run's
  // raw size straight off the stub metadata instead.
  // One number for this block, whatever its shape. A stub-described span
  // contributes `stub.steps` — the Runtime's rendering-accounting of the rows
  // it covers (one per thought, one per tool invocation) — plus the rows the
  // window delivered raw. Reading `rawCount` here (the coordinate width) made
  // a tool-heavy run show ~2x and drop by half on expand; reading
  // `pairedItems.length` instead made the number change the moment the fetched
  // rows landed. This sum is identical collapsed, expanded, and fused.
  const stepCount =
    (stub?.steps ?? 0) +
    countExploreSteps(items.filter((m) => !isShellJobCompletedRow(m)));
  const visualCanvasPath = useMemo(() => findVisualCanvasRelPath(effectiveItems), [effectiveItems]);
  const visualCanvasShotSeqValue = useMemo(() => visualCanvasShotSeq(effectiveItems), [effectiveItems]);

  // Count tool_calls that have NOT yet been paired with a tool_result.
  // Derived once here so the collapsed-header "M running" badge can read
  // the same source of truth instead of recomputing over `pairedItems`
  // a second time.
  const pendingToolsCount = pairedItems.filter(
    (item) => item.kind === "tool" && !item.result
  ).length;

  // Still have tool_calls without results
  const hasPendingTools = pendingToolsCount > 0;

  // Live ThinkBlock: shown only when (a) the agent is actively thinking,
  // AND (b) the live thought is NOT already folded into this block's
  // items[] by the adapter.
  //
  // ADR-050: when atTail, the adapter folds `liveBuffer.thinkingStream`
  // into the explore_group's items[] and marks the block `isLive: true`.
  // In that case the PairedExploreItem already renders the thought, so
  // the live ThinkBlock must NOT render (it would be a duplicate).
  //
  // When NOT atTail (user scrolled away), the adapter excludes
  // liveBuffer entries from blocks, so `isLive=false` and the live
  // ThinkBlock is the only way to show the streaming preview.
  //
  // Pre-ADR-050, this checked `pairedItems[0].kind !== "thought"`, which
  // only looked at the FIRST item.  When tool_calls preceded the live
  // thought in the same explore_group, the check passed incorrectly and
  // the live ThinkBlock rendered as a duplicate of PairedExploreItem.
  const liveThoughtNotYetLoaded = !!isThinking && !isLive;

  // The pending authorizations THIS block owns — the ones whose tool_call
  // row sits in `items[]` and whose session is the current one.  Computed
  // as a key SET rather than a boolean: two tools can be awaiting a
  // decision at once, and the block must stay open until the LAST of them
  // is answered.
  //
  // The set is read from `pairedItems` — the same rows `ToolCallItem`
  // draws its Allow / Deny pair from (a `tool_call` with no paired result,
  // pairing keyed on `tool_call_id`) — so the fold and the button cannot
  // disagree.  Deriving it by TOOL NAME instead ("is there any
  // tool_result named `bash` in this block?") made them disagree on the
  // common execution-session shape: the agent ran `bash` once, got a
  // result, then asked something riskier, and the earlier result silenced
  // the second call's authorization — the button existed, the block stayed
  // folded, and the pending decision was invisible.
  const pendingApprovalKeys = useMemo(() => {
    if (!pendingApproval) return [] as string[];
    // t-01412679 §9.5: a lazy stub has NO rows to pair approvals against —
    // the set stays structurally empty, so the pending-driven force-expand
    // below can never half-open an empty block. Today a pending can only
    // live on the live tail (raw rows, never stubbed) and `pendingApproval`
    // is cleared on session load; this guard is the invariant, not a patch.
    if (isLazyStub && items.length === 0) return [] as string[];
    const keys: string[] = [];
    for (const paired of pairedItems) {
      if (paired.kind !== "tool" || paired.result) continue;
      if (paired.call.type !== "tool_call") continue;
      const id = paired.call.toolCallId;
      if (!id) continue;
      const ev = pendingApproval[id];
      if (ev && approvalMatchesSession(ev, currentSessionId)) keys.push(id);
    }
    return keys;
  }, [pendingApproval, currentSessionId, pairedItems, isLazyStub]);

  const hasPendingApproval = pendingApprovalKeys.length > 0;

  // The ONE condition that opens the block on its own: a pending tool
  // authorization.  A control hidden behind a fold is not answerable
  // (ADR-106 D8 — the same rule the execution block follows for a round
  // parked on an unanswered card).
  //
  // `openedByApproval` remembers that THIS open was the authorization's
  // doing, not the reader's: when the decision lands the block folds
  // itself again.  A block the reader opened by hand stays open — the
  // reader's choice to read the work survives the round that triggered it.
  const openedByApproval = useRef(false);

  // The pending set, as a stable string: the effect below reacts to the
  // SET changing (not to the boolean flipping), so two authorizations
  // arriving one after the other open the block once, and the block closes
  // only when the last one is answered.  The count is part of the key so an
  // empty set is distinguishable from a set of empty keys.
  const pendingKey = `${pendingApprovalKeys.length}:${pendingApprovalKeys.join(",")}`;

  useEffect(() => {
    if (hasPendingApproval) {
      setExpanded(true);
      openedByApproval.current = true;
      // Auto-scroll to bottom so the approval button is visible
      const t = setTimeout(() => {
        if (contentRef.current) {
          contentRef.current.scrollTop = contentRef.current.scrollHeight;
        }
      }, 0);
      return () => clearTimeout(t);
    } else if (openedByApproval.current) {
      // Every decision landed (allow / deny / timeout): the questions are
      // settled, so the block returns to its resting folded shape.
      setExpanded(false);
      openedByApproval.current = false;
    }
    // The effect reacts to the pending SET, not to its identity: a new
    // `pendingApproval` object with the same authorizations is not a change.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingKey]);

  // The decision itself folds the block.  The store round-trip that clears
  // `pendingApproval` is asynchronous, so folding here makes the block
  // react to the CLICK rather than to the echo — the reader asked a
  // question, answered it, and the fold is gone before the answer is.
  // With another authorization still pending, the block stays open: it
  // still owes the reader an answerable control.
  const handleApprove = useCallback(
    (action: "allow" | "deny", approval: ToolApprovalNeededEvent) => {
      onApprove?.(action, approval);
      const answeredKey = approval.tool_call_id || approval.request_id;
      const stillPending = pendingApprovalKeys.some((k) => k !== answeredKey);
      if (!stillPending) {
        setExpanded(false);
        openedByApproval.current = false;
      }
    },
    [onApprove, pendingApprovalKeys],
  );

  return (
    <div className="max-w-[var(--content-max-width)]">
      {/* Header: clickable toggle */}
      <button
        onClick={() => {
          const next = !expanded;
          setExpanded(next);
          // t-01412679: opening a lazy stub is the one moment its raw rows
          // are worth a request. Idempotent + in-flight deduped store-side.
          if (next && isLazyStub) onFetchDetail?.();
          // A manual toggle takes the block back from the authorization:
          // if the reader closes it by hand, the pending decision must not
          // re-open it behind their back — and if they open it by hand,
          // the block stays open when the decision lands.
          if (!next) {
            openedByApproval.current = false;
          }
        }}
        aria-expanded={expanded}
        className="flex w-fit max-w-full items-center gap-2 whitespace-nowrap rounded-md bg-transparent px-2.5 py-1.5 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10  dark:hover:bg-[var(--color-accent)]/15"
        style={{ fontSize: EXPLORE_FONT_SIZE }}
      >
        <Search className="h-3.5 w-3.5 shrink-0 text-text-tertiary " />
        <span className="shrink-0 font-medium text-text-tertiary ">
          {settled ? t("exploreBlock.explored") : t("exploreBlock.exploring")}
        </span>
        <span className="shrink-0 text-text-tertiary ">
          ({t("exploreBlock.step", { count: stepCount })}
          {/* When collapsed and at least one tool is still awaiting its
              result, append a "· M running" suffix so the user can see
              progress without expanding the block. Suppressed when expanded
              (the per-row status icons already convey the same info) and
              when the run is settled (no work in flight). */}
          {!expanded && !settled && hasPendingTools && (
            <>
              {" · "}
              {t("exploreBlock.running", { count: pendingToolsCount })}
            </>
          )}
          )
        </span>
        {/* t-01412679: a collapsed stub shows the run's tool names straight
            off its metadata — the chip line a raw run draws from its rows,
            without the rows. First 3 unique names, "+N" for the rest. The
            names TRUNCATE instead of wrapping: the chip is one line, and a
            wrapped chip made the reader parse two rows of labels out of a
            summary. "+N" stays outside the truncating span so the count of
            the tools not shown can never be the part that gets cut. */}
        {!expanded && isLazyStub && stub && stub.tools.length > 0 && (() => {
          const uniq = Array.from(new Set(stub.tools));
          const shown = uniq.slice(0, 3);
          const rest = uniq.length - shown.length;
          return (
            <>
              <span className="min-w-0 truncate text-text-tertiary opacity-80">
                {" · "}{shown.join(", ")}
              </span>
              <span className="shrink-0 text-text-tertiary opacity-80">
                {rest > 0 ? ` +${rest}` : ""}{stub.toolsTruncated ? "…" : ""}
              </span>
            </>
          );
        })()}
        {expanded ? (
          <ChevronDown className="ml-auto h-3.5 w-3.5 shrink-0 text-text-tertiary" />
        ) : (
          <ChevronRight className="ml-auto h-3.5 w-3.5 shrink-0 text-text-tertiary" />
        )}
      </button>

      {visualCanvasPath && (
        <div className="mt-1.5">
          <VisualCanvasCard
            relPath={visualCanvasPath}
            sessionId={currentSessionId}
            reloadSeq={visualCanvasShotSeqValue}
          />
        </div>
      )}

      {/* Expanded content: full ThinkBlock + paired ToolCall rendering */}
      {expanded && (
        <OverlayScrollbar
          ref={contentRef}
          maxHeight={288}
          containerClassName="flex-none max-h-72 ml-2 mt-1 rounded-md border-l-2 border-border-strong bg-transparent"
          /* No `overscroll-contain` and no wheel stopPropagation here: this is
           * a NESTED scroller inside the transcript, so once it reaches its own
           * end the wheel must chain outward. Containing it traps the cursor's
           * whole gesture inside the block — `OverlayScrollbar` already stops
           * propagation only while this viewport can still scroll in the
           * wheel's direction, which is the guard that was meant. */
          className="pl-3 pr-2 py-2"
        >
          <div className="flex flex-col gap-0.5">
            {/* t-01412679: expanded but the detail fetch is still in flight —
                the header already told the reader what this run is, so a
                quiet line beats a spinner while the rows arrive. */}
            {isLazyStub && (
              <div
                className="text-text-tertiary"
                style={{ fontSize: EXPLORE_FONT_SIZE }}
              >
                {detailError ? (
                  <span className="inline-flex items-center gap-2">
                    {t("exploreBlock.detailLoadError")}
                    <button
                      onClick={onFetchDetail}
                      className={cardButtonNeutral}
                    >
                      {t("exploreBlock.retryDetail")}
                    </button>
                  </span>
                ) : (
                  t("exploreBlock.loadingDetail")
                )}
              </div>
            )}
            {pairedItems.map((paired, idx) => (
              <PairedExploreItem key={idx} item={paired} isStreaming={isStreaming} pendingApproval={pendingApproval} currentSessionId={currentSessionId} onApprove={handleApprove} onCancelTool={onCancelTool} toolProgress={toolProgress} />
            ))}
            {/* Live thought anchored at the BOTTOM (after paired items).
                Rationale:  the live thought is the freshest item currently
                being produced, so it should be the last / bottom-most
                entry the user sees.  Once HTTP refresh lands the thought
                into items[], buildPairedItems will hoist it into its
                proper chronological position above this slot, and the
                live ThinkBlock disappears (liveThoughtNotYetLoaded=false).
                The container auto-scrolls to scrollHeight (see useEffect
                above) so the bottom-anchored live thought is always in
                view while it streams. */}
            {liveThoughtNotYetLoaded && (
              <ThinkBlock
                content={thinkingContent ?? ""}
                isStreaming={true}
                startTime={thinkingStartTime ?? undefined}
              />
            )}
            {/* ADR-126: transparent completion rows at the end of the explore
                body — same panel, not a gray chip outside the block. */}
            {completionItems.map((msg) => {
              const props = shellJobCompletedFromMeta(
                (msg.metadata ?? {}) as Record<string, unknown>,
                msg.content ?? "",
              );
              return (
                <ShellJobCompletedCard key={msg.id} {...props} nested />
              );
            })}
          </div>
        </OverlayScrollbar>
      )}
    </div>
  );
}, (prev, next) => {
  // items reference changes only when new explore items arrive.
  // onApprove is excluded — it's an inline callback that changes every render.
  return prev.items === next.items
    && prev.isStreaming === next.isStreaming
    && prev.pendingApproval === next.pendingApproval
    // The pending-authorization set is session-scoped, so a session change
    // can change whether this block owes the reader an open control.
    && prev.currentSessionId === next.currentSessionId
    && prev.settled === next.settled
    && prev.toolProgress === next.toolProgress
    && prev.onCancelTool === next.onCancelTool
    && prev.isThinking === next.isThinking
    && prev.thinkingContent === next.thinkingContent
    && prev.thinkingStartTime === next.thinkingStartTime
    && prev.isLive === next.isLive
    // t-01412679: stub identity — the block must re-render when its detail
    // rows land (the whole point of the lazy path) and when the locate hint
    // arrives. `onFetchDetail` is excluded like `onApprove`: inline callback,
    // its identity changing means nothing about this block's data.
    && prev.stub === next.stub
    && prev.details === next.details
    && prev.detailError === next.detailError
    && prev.autoExpand === next.autoExpand;
});

/** Pair tool_call with its corresponding tool_result.
 *
 * Pairing is keyed EXCLUSIVELY on `toolCallId`. The backend assigns a
 * unique `tool_call_id` per LLM-issued tool invocation at tool-dispatch
 * time (see `acowork-runtime` builtin tools) and stamps the SAME id on
 * the emitted `tool_call` record AND its `tool_result` record. This id
 * is stable across transport (MQTT live, JSONL history), across order
 * (parallel calls may arrive in any order), and across reconnection
 * (replay emits records with the same id). Using `toolName` for pairing
 * is unsafe: many calls share a name (`file_read`, `content_search`,
 * `shell`, `bash`) and out-of-order delivery then mismatches them, which
 * is what produced the "tool_call split into two" rendering bug.
 *
 * Fallback policy:
 *  - tool_call without toolCallId → rendered as a standalone call;
 *    any result with the same absent id cannot be matched — we leave
 *    both as visible siblings rather than silently mispair.
 *  - tool_result without toolCallId → orphan; rendered standalone.
 *
 * The pair loop walks items in order so that streaming pendings appear
 * in the natural arrival sequence; the matching itself is id-based, so
 * the result may legitimately appear AFTER its call (e.g. MQTT
 * reordering, slow tool execution).
 */
type PairedItem =
  | { kind: "thought"; msg: ChatMessage }
  | { kind: "tool"; call: ChatMessage; result?: ChatMessage }
  | { kind: "other"; msg: ChatMessage };

function buildPairedItems(items: ChatMessage[]): PairedItem[] {
  // Index all tool_results by toolCallId for O(1) lookup. Results with
  // no toolCallId cannot be paired and are kept as standalone orphans.
  const resultsById = new Map<string, ChatMessage>();
  const orphanResults: ChatMessage[] = [];
  for (const msg of items) {
    if (msg.type === "tool_result") {
      if (msg.toolCallId) resultsById.set(msg.toolCallId, msg);
      else orphanResults.push(msg);
    }
  }

  const consumedResults = new Set<string>();
  const paired: PairedItem[] = [];

  for (const msg of items) {
    if (msg.type === "thought") {
      paired.push({ kind: "thought", msg });
    } else if (msg.type === "tool_call") {
      let result: ChatMessage | undefined;
      if (msg.toolCallId) {
        const candidate = resultsById.get(msg.toolCallId);
        if (candidate && !consumedResults.has(candidate.id)) {
          consumedResults.add(candidate.id);
          result = candidate;
        }
      }
      paired.push({ kind: "tool", call: msg, result });
    } else if (msg.type === "tool_result") {
      // Skip if already consumed by a tool_call pairing via id.
      if (msg.toolCallId && consumedResults.has(msg.id)) continue;
      // Orphan (no toolCallId or duplicate id) — show standalone.
      paired.push({ kind: "tool", call: msg });
    } else {
      paired.push({ kind: "other", msg });
    }
  }

  // Tool_results with no toolCallId never landed in resultsById, so the
  // main loop above never consumed them. Append them at the end so the
  // order stays roughly sequential.
  for (const orphan of orphanResults) {
    paired.push({ kind: "tool", call: orphan });
  }

  return paired;
}

/** Render a paired item */
function PairedExploreItem({ item, isStreaming, pendingApproval, currentSessionId, onApprove, onCancelTool, toolProgress }: { item: PairedItem; isStreaming: boolean; pendingApproval?: Record<string, ToolApprovalNeededEvent> | null; currentSessionId?: string | null; onApprove?: (action: "allow" | "deny", approval: ToolApprovalNeededEvent) => void; onCancelTool?: (toolCallId: string) => void; toolProgress?: Record<string, { elapsedMs: number; timeoutMs: number }> }) {
  // Convergent model: content always comes from the frozen message.
  if (item.kind === "thought") {
    const content = item.msg.content;
    return (
      <ThinkBlock
        content={content}
        isStreaming={isStreaming && !item.msg.endTime}
        hasReplyStarted={false}
        startTime={item.msg.startTime}
        endTime={item.msg.endTime}
      />
    );
  }

  if (item.kind === "tool") {
    return <ToolCallItem call={item.call} result={item.result} pendingApproval={pendingApproval} currentSessionId={currentSessionId} onApprove={onApprove} onCancelTool={onCancelTool} toolProgress={toolProgress} />;
  }

  // Fallback
  return (
    <div className="text-text-tertiary " style={{ fontSize: EXPLORE_FONT_SIZE }}>
      {item.msg.content.slice(0, 120)}
    </div>
  );
}

/** Tool call + result paired display: icon + tool name + status indicator + expandable details */
function ToolCallItem({ call, result, pendingApproval, currentSessionId, onApprove, onCancelTool, toolProgress }: { call: ChatMessage; result?: ChatMessage; pendingApproval?: Record<string, ToolApprovalNeededEvent> | null; currentSessionId?: string | null; onApprove?: (action: "allow" | "deny", approval: ToolApprovalNeededEvent) => void; onCancelTool?: (toolCallId: string) => void; toolProgress?: Record<string, { elapsedMs: number; timeoutMs: number }> }) {
  // ADR-045: local "cancelling" UI state for button feedback
  const [cancelling, setCancelling] = useState(false);

  // ADR-045: pull heartbeat entry for THIS tool. undefined = no heartbeat yet.
  // First heartbeat arrives 5s after tool starts → we stay in Phase A until then.
  const progressEntry = toolProgress?.[call.toolCallId ?? ""];
  const showProgress = progressEntry !== undefined;

  const handleCancel = useCallback(() => {
    // ADR-045 debug breadcrumb: surface the actual values to DevTools so we
    // can diagnose "button does nothing" reports. Safe to keep in dev —
    // negligible cost and users can always check the console.
    console.info("[ADR-045] handleCancel", {
      toolCallId: call.toolCallId,
      onCancelToolType: typeof onCancelTool,
      progressEntry,
      showProgress,
    });
    if (!call.toolCallId || cancelling || !onCancelTool) return;
    setCancelling(true);
    onCancelTool(call.toolCallId);
  }, [call.toolCallId, onCancelTool, cancelling, progressEntry, showProgress]);

  const { t } = useTranslation();
  const [showDetails, setShowDetails] = useState(false);
  const toolName = call.toolName ?? "tool";
  const isShell = isShellTool(toolName);
  const Icon = isShell ? Terminal : Wrench;

  // Determine status from result
  const isSuccess = result?.toolStatus === "success";
  const isError = result?.toolStatus === "error";
  const isPendingResult = !result;

  // Localized tool label: e.g. "Reading" while running, "Read" once done.
  // Falls back to the raw tool name (e.g. "file_read") if no translation is found,
  // so adding a new builtin tool doesn't immediately break the UI.
  const toolLabel = t(
    `tools.${toolName}.${isPendingResult ? "running" : "done"}`,
    { defaultValue: toolName },
  );

  // Check if this specific tool_call has a pending approval for the current session
  const specificApproval = pendingApproval && call.toolCallId ? pendingApproval[call.toolCallId] : undefined;
  const needsApproval = specificApproval
    ? approvalMatchesSession(specificApproval, currentSessionId) && isPendingResult
    : false;

  // Countdown timer for approval timeout
  const [remainingSecs, setRemainingSecs] = useState<number | null>(null);
  useEffect(() => {
    if (!needsApproval || !specificApproval?.approval_timeout_secs) {
      setRemainingSecs(null);
      return;
    }
    const total = specificApproval.approval_timeout_secs;
    setRemainingSecs(total);
    const interval = setInterval(() => {
      setRemainingSecs((prev) => {
        if (prev === null || prev <= 1) {
          clearInterval(interval);
          return 0;
        }
        return prev - 1;
      });
    }, 1000);
    return () => clearInterval(interval);
  }, [needsApproval, specificApproval?.approval_timeout_secs]);

  // Hide approval when countdown reaches 0 (Runtime auto-rejects)
  const showApproval = needsApproval && remainingSecs !== 0;
  const countdownLabel = remainingSecs !== null && remainingSecs > 0
    ? `${Math.floor(remainingSecs / 60)}:${String(remainingSecs % 60).padStart(2, "0")}`
    : remainingSecs === 0 ? "expired" : null;

  let summary = "";
  try {
    const params = JSON.parse(call.content || "{}");
    summary = summarizeToolCall(toolName, params, result, isShell);
  } catch {
    summary = clipSummary(call.content);
  }

  // Detect compressed tool result (replaced by context_recall placeholder)
  const isCompressed = result?.content?.startsWith("[Tool result compressed");

  return (
    <div className="min-w-0">
      <div
        className="flex min-w-0 w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left transition-colors hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
        style={{ fontSize: EXPLORE_FONT_SIZE }}
      >
        <button className="flex min-w-0 flex-1 items-center gap-2" onClick={() => setShowDetails(!showDetails)}>
          <Icon className="h-3.5 w-3.5 shrink-0 text-text-tertiary" />
          <span className="shrink-0 font-medium text-text-secondary ">{toolLabel}</span>
          {summary && (
            <span
              className="min-w-0 flex-1 truncate ml-1 text-left text-text-tertiary "
              title={summary}
            >
              {summary}
            </span>
          )}
          {showProgress && progressEntry && call.toolCallId && (
            <div className="ml-2 flex items-center gap-2 text-10 text-text-tertiary ">
              <div className="relative h-0.5 w-12 overflow-hidden rounded-full bg-surface-hover">
                <div
                  className="absolute inset-y-0 left-0 bg-warning-solid transition-[width] duration-500"
                  style={{ width: `${Math.min(100, (progressEntry.elapsedMs / progressEntry.timeoutMs) * 100).toFixed(1)}%` }}
                />
              </div>
              <span className="tabular-nums">{formatDuration(progressEntry.elapsedMs)}</span>
              {onCancelTool && (
                <button
                  onClick={handleCancel}
                  disabled={cancelling}
                  className="ml-1 text-text-tertiary hover:text-danger-icon transition-colors disabled:opacity-30"
                  title={t("exploreBlock.cancelTool")}
                  aria-label={t("exploreBlock.cancelTool")}
                >
                  <Square className="h-4 w-4 fill-current" />
                </button>
              )}
            </div>
          )}
          {isCompressed && (
            <span className="shrink-0 rounded bg-warning-surface-hover px-1.5 py-0.5 text-10 font-medium text-warning-quiet">
              已压缩
            </span>
          )}
        </button>
        {/* Approval buttons — shown when this tool needs user approval */}
        {showApproval && onApprove && specificApproval && (
          <div className="flex items-center gap-1 shrink-0" onClick={(e) => e.stopPropagation()}>
            {countdownLabel && countdownLabel !== "expired" && (
              <span className="text-10 font-mono text-warning shrink-0 min-w-[2.5rem] text-right">
                {countdownLabel}
              </span>
            )}
            <button
              onClick={() => onApprove("deny", specificApproval)}
              className={cardButtonNeutral}
            >
              Deny
            </button>
            <button
              onClick={() => onApprove("allow", specificApproval)}
              className={cardButtonAccent}
              style={{ backgroundColor: "var(--color-accent-strong)" }}
            >
              Allow
            </button>
          </div>
        )}
        {/* Expired indicator */}
        {needsApproval && remainingSecs === 0 && (
          <span className="text-10 text-danger-icon shrink-0">
            Timed out
          </span>
        )}
        {/* Status indicator */}
        {isSuccess ? (
          <Check className="h-3 w-3 shrink-0" style={{ color: "var(--color-accent)" }} />
        ) : isError && /^Error: Cancelled by user/.test(result.content) ? (
          // ADR-045: cancellation reuses the X glyph (consistent with other
          // "non-success" terminations) but is amber, not red, to signal that
          // the user caused it — distinct from a tool error.
          <X
            className="h-3 w-3 shrink-0 text-warning"
            aria-label={t("exploreBlock.cancelledByUser")}
          />
        ) : isError ? (
          <X className="h-3 w-3 shrink-0 text-danger-icon" />
        ) : isPendingResult && !showProgress && !showApproval ? (
          <span className="h-3 w-3 shrink-0 animate-pulse rounded-full bg-surface-strong" />
        ) : null}
        <button onClick={() => setShowDetails(!showDetails)}>
          {showDetails ? (
            <ChevronDown className="h-3 w-3 shrink-0 text-text-tertiary" />
          ) : (
            <ChevronRight className="h-3 w-3 shrink-0 text-text-tertiary" />
          )}
        </button>
      </div>
      {/* ADR-135 D12 U1/U8: lightweight subagent bubble (live + terminal). */}
      {toolName === "intent_send" && (
        <SubagentLightBubble
          callContent={call.content}
          resultContent={result?.content}
          isPending={isPendingResult}
          isError={!!isError}
          isSuccess={!!isSuccess}
        />
      )}
      {showDetails && (
        <div className="mt-0.5 ml-5 space-y-0.5">
          {/* Call params */}
          <pre className="rounded bg-surface p-2 text-text-secondary  whitespace-pre-wrap break-all" style={{ fontSize: EXPLORE_DETAIL_FONT_SIZE }}>
            {call.content}
          </pre>
          {/* Result */}
          {result && (
            <pre className={`rounded p-2 whitespace-pre-wrap break-all ${isError ? "bg-danger-surface text-danger-text" : "bg-[var(--color-accent)]/10 text-text-secondary dark:bg-[var(--color-accent)]/10 "}`} style={{ fontSize: EXPLORE_DETAIL_FONT_SIZE }}>
              {/* ADR-035 D9.2: backend already truncates tool_result to first 5 lines
                  in ALL paths (MQTT + HTTP); frontend does NOT re-truncate. */}
              {result.content}
            </pre>
          )}
        </div>
      )}
    </div>
  );
}

function SubagentLightBubble({
  callContent,
  resultContent,
  isPending,
  isError,
  isSuccess,
}: {
  callContent: string;
  resultContent?: string;
  isPending: boolean;
  isError: boolean;
  isSuccess: boolean;
}) {
  const selectedAgentId = useAgentStore((s) => s.selectedAgentId);
  const parentSessionId = useChatStore((s) =>
    selectedAgentId ? s.agentStates[selectedAgentId]?.activeSessionId ?? null : null,
  );
  const sessionStatus = useChatStore((s) => {
    if (!selectedAgentId || !parentSessionId) return null;
    return s.agentStates[selectedAgentId]?.sessionStates[parentSessionId]?.sessionStatus ?? null;
  });
  const pendingApproval = useChatStore((s) => {
    if (!selectedAgentId || !parentSessionId) return null;
    return s.agentStates[selectedAgentId]?.sessionStates[parentSessionId]?.pendingApproval ?? null;
  });
  const openCapsule = useSubagentCapsuleStore((s) => s.openCapsule);
  const patchCapsule = useSubagentCapsuleStore((s) => s.patchCapsule);

  const fromCall = parseSubagentTargetFromCall(callContent);
  const parsed = resultContent ? parseInProcessSubagentResult(resultContent) : null;
  const name = parsed?.name ?? fromCall;
  if (!name || !selectedAgentId || !parentSessionId) return null;

  // Parent session often stays `tool_executing` while blocked in sync
  // intent_send; projected child cards still land in `pendingApproval`.
  const hasProjectedCard =
    !!pendingApproval && Object.keys(pendingApproval).length > 0;
  const phase = getProcessingPhase(sessionStatus);

  let status: SubagentLiveStatus = "idle";
  if (isError) status = "failed";
  else if (isPending) {
    status =
      hasProjectedCard || phase === "waiting_approval"
        ? "waiting_approval"
        : "running";
  } else if (isSuccess) status = "idle";

  const needsAttention = status === "waiting_approval";
  const summary = parsed?.reply.trim().slice(0, 240) ?? "";
  const canOpen = !!parsed?.sessionId;

  // Keep an already-open capsule's live status in sync (U8).
  useEffect(() => {
    patchCapsule(selectedAgentId, parentSessionId, name, { liveStatus: status });
  }, [selectedAgentId, parentSessionId, name, status, patchCapsule]);

  return (
    <button
      type="button"
      disabled={!canOpen}
      className={`ml-5 mt-1 flex max-w-md flex-col gap-0.5 rounded-lg border px-3 py-2 text-left transition-colors ${
        needsAttention
          ? "border-danger/50 bg-danger/5 ring-1 ring-danger/30"
          : "border-accent/30 bg-accent/5 hover:border-accent/60"
      } ${!canOpen ? "cursor-default opacity-90" : ""}`}
      data-testid="subagent-light-bubble"
      data-status={status}
      data-attention={needsAttention ? "true" : "false"}
      onClick={() => {
        if (!parsed) return;
        openCapsule(selectedAgentId, {
          name: parsed.name,
          childSessionId: parsed.sessionId,
          summary: parsed.reply.trim(),
          parentSessionId,
          liveStatus: status,
        });
      }}
    >
      <span className="flex items-center gap-1.5 text-[10px] font-medium uppercase tracking-wide text-accent">
        <span>subagent:{name}</span>
        <span
          className={`rounded px-1 py-px text-[9px] font-normal normal-case tracking-normal ${
            needsAttention
              ? "bg-danger/15 text-danger"
              : status === "running"
                ? "bg-warning/15 text-warning"
                : status === "failed"
                  ? "bg-danger/10 text-danger"
                  : "bg-surface-muted text-fg-quiet"
          }`}
        >
          {subagentStatusLabel(status)}
        </span>
        {needsAttention && (
          <span
            className="h-1.5 w-1.5 rounded-full bg-danger-solid"
            data-testid="subagent-bubble-attention-dot"
            aria-label="Needs approval"
          />
        )}
      </span>
      <span className="line-clamp-3 text-xs text-fg-quiet">
        {isPending
          ? needsAttention
            ? "Waiting for tool approval on parent…"
            : "Running…"
          : summary || (isError ? "Failed" : "Open read-only transcript")}
      </span>
    </button>
  );
}
