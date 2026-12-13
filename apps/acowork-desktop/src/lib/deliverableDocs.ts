/**
 * A turn's *online-document* deliverables — derived in the frontend from facts.
 *
 * ## Where the fact comes from
 *
 * A doc-service document is addressable by `doc_id` through the Gateway doc
 * proxy from any machine. The fact (`doc_id`, `path`, `name`, `version`) is
 * stamped by the Runtime onto the `tool_result`'s `metadata.doc` (see the
 * Runtime's `agent::doc_deliverables` adapter). It rides metadata — not content —
 * because the live MQTT path truncates `tool_result` content to five lines
 * (ADR-035 D9.2), which would otherwise make a pretty-printed envelope
 * unparseable live. Metadata is never truncated, so the live banner matches the
 * restored one. This module turns that fact into a display deliverable; the
 * Runtime supplies the fact, the frontend decides what to show.
 *
 * ## Legacy fallback
 *
 * Sessions persisted before the metadata stamp carry the fact only in the MCP
 * result envelope (`tool_result` content). For those, this module still parses
 * the envelope: the wrapper serializes a text-only result as
 * `{"content":[{"type":"text","text":"<inner JSON>"}],...}`, whose inner JSON is
 * the doc service's response:
 *   - `doc_write` applied: `{status:"applied", doc_id, name, path, version}`
 *     (a `pending_review` proposal is NOT a deliverable — nothing landed yet);
 *   - `doc_move`: `{doc_id, name, path, version}` (no status field).
 *
 * Recognition is by the tool's bare name (`mcp_<server>__doc_write` /
 * `__doc_move`), not a hardcoded server name, plus a shape check on the result,
 * so a custom-named doc server still works and an unrelated tool cannot fake a
 * card. This adapter is isolated from the tool-agnostic file path (ADR-119).
 */
import type { ChatMessage } from "./types";

/** One online document a turn produced, addressable by `doc_id`. */
export interface DeliverableDoc {
  docId: string;
  /** Library-relative path, e.g. `Projects/p-x/评审/y.md`. */
  path: string;
  /** Document title (the path's stem). */
  name: string;
  /** Version at the time of the write/move. */
  version: number;
}

/**
 * Wire → typed, ONCE, at ingest: the online documents a persisted
 * `deliverables` row carries on `metadata.docs`.
 *
 * Same rule as [`parseDeliverableFiles`](deliverableFiles.ts): a row's stored
 * shape is read at the transcript's boundary and nowhere else, so every layer
 * above it — the derivation, the renderer — holds one typed shape and cannot
 * disagree about keys. Tolerant by construction: a malformed element is
 * dropped, never thrown.
 */
export function parseDeliverableDocs(
  metadata: Record<string, unknown> | undefined | null,
): DeliverableDoc[] {
  const raw = metadata?.docs;
  if (!Array.isArray(raw)) return [];
  const out: DeliverableDoc[] = [];
  const seen = new Set<string>();
  for (const entry of raw) {
    if (!entry || typeof entry !== "object") continue;
    const r = entry as Record<string, unknown>;
    const docId = typeof r.docId === "string" ? r.docId : "";
    const path = typeof r.path === "string" ? r.path : "";
    if (!docId || !path || seen.has(docId)) continue;
    seen.add(docId);
    const name = typeof r.name === "string" && r.name ? r.name : path;
    const version = typeof r.version === "number" && Number.isFinite(r.version) ? r.version : 0;
    out.push({ docId, path, name, version });
  }
  return out;
}

/** The file name a person reads: the path's last segment. */
export function deliverableDocFileName(doc: DeliverableDoc): string {
  const segments = doc.path.split("/");
  return segments[segments.length - 1] || doc.name || doc.docId;
}

/** Is this tool name a doc-service write/move, regardless of server name? */
function docToolKind(toolName: string | undefined): "write" | "move" | null {
  if (!toolName || !toolName.startsWith("mcp_")) return null;
  if (toolName.endsWith("__doc_write")) return "write";
  if (toolName.endsWith("__doc_move")) return "move";
  return null;
}

/** Unwrap the MCP CallToolResult envelope to the inner result object. */
function unwrapMcpResult(content: string): Record<string, unknown> | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(content);
  } catch {
    // Truncated live content (the MQTT path caps tool_result at 5 lines) or a
    // non-JSON result: nothing to derive yet. The full disk projection parses.
    return null;
  }
  if (!parsed || typeof parsed !== "object") return null;
  const obj = parsed as Record<string, unknown>;
  // Envelope shape: { content: [{ type:"text", text:"<inner>" }, ...] }.
  if (Array.isArray(obj.content)) {
    const texts: string[] = [];
    for (const block of obj.content) {
      if (block && typeof block === "object") {
        const b = block as Record<string, unknown>;
        if (b.type === "text" && typeof b.text === "string") texts.push(b.text);
      }
    }
    if (texts.length === 0) return null;
    try {
      const inner = JSON.parse(texts.join("\n"));
      return inner && typeof inner === "object" ? (inner as Record<string, unknown>) : null;
    } catch {
      return null;
    }
  }
  // Already the inner result object (a future wrapper may pass it through).
  return obj;
}

/** Map a doc fact object (snake_case on the wire) to a DeliverableDoc. */
function docFromFact(fact: Record<string, unknown>): DeliverableDoc | null {
  const docId = typeof fact.doc_id === "string" ? fact.doc_id : "";
  const path = typeof fact.path === "string" ? fact.path : "";
  if (!docId || !path) return null;
  const name = typeof fact.name === "string" && fact.name ? fact.name : path;
  const version =
    typeof fact.version === "number" && Number.isFinite(fact.version) ? fact.version : 0;
  return { docId, path, name, version };
}

/**
 * Read the doc fact a row's **metadata** carries (`metadata.doc`), or null.
 *
 * This is the shape every path shares: a live `tool_result` row's `toolData`,
 * and one element of an `explore_stub`'s forwarded `facts` — same keys, same
 * parser, so a turn reconstructs identically whether it was streamed or
 * reloaded from a projected history page.
 */
export function docFromMetadata(
  metadata: Record<string, unknown> | undefined | null,
): DeliverableDoc | null {
  const fact = metadata?.doc;
  if (!fact || typeof fact !== "object") return null;
  return docFromFact(fact as Record<string, unknown>);
}

/**
 * Parse one tool_result message into a produced document, or null.
 *
 * Reads the Runtime-stamped `metadata.doc` fact first (it survives the live
 * 5-line content truncation), then falls back to parsing the persisted MCP
 * envelope for older sessions. Tolerant by construction: a malformed,
 * truncated, pending-review, or unrelated result degrades to "no document"
 * rather than throwing inside the transcript renderer.
 */
export function parseDocToolResult(msg: ChatMessage): DeliverableDoc | null {
  if (msg.type !== "tool_result") return null;
  // A failed call produced nothing.
  if (msg.toolStatus === "error") return null;
  // Preferred: the fact the Runtime stamped on metadata (live == restored).
  const stamped = docFromMetadata(msg.toolData);
  if (stamped) return stamped;
  // Legacy fallback: the persisted MCP envelope in content.
  const kind = docToolKind(msg.toolName);
  if (!kind) return null;
  const inner = unwrapMcpResult(msg.content);
  if (!inner) return null;
  // doc_write carries a status; only an applied write landed a document.
  // doc_move has no status field and always names the moved document.
  if (kind === "write" && inner.status !== "applied") return null;
  return docFromFact(inner);
}

/**
 * Read the removal fact a row's **metadata** carries (`metadata.doc_removed`),
 * or null. The complement of [`docFromMetadata`]: one document this call put in
 * the trash, by id.
 *
 * It is a fact about the turn's artifacts rather than an artifact, and it exists
 * because a document written and removed **inside one turn** (a permission probe,
 * a scratch page) keeps its `doc_write` fact — the file survivorship sweep only
 * stats workspace files, so nothing else would ever retire the card.
 */
export function docRemovalFromMetadata(
  metadata: Record<string, unknown> | undefined | null,
): string | null {
  const fact = metadata?.doc_removed;
  if (!fact || typeof fact !== "object") return null;
  const docId = (fact as Record<string, unknown>).doc_id;
  return typeof docId === "string" && docId ? docId : null;
}

/**
 * The document this row removed, or null.
 *
 * Metadata first (it survives the live 5-line content truncation), then the
 * persisted MCP envelope for older sessions — `doc_remove` answers
 * `{removed:true, doc_id, path}`, and a refusal (`removed:false`, an ACL denial)
 * removed nothing.
 */
export function parseDocRemovalToolResult(msg: ChatMessage): string | null {
  if (msg.type !== "tool_result") return null;
  if (msg.toolStatus === "error") return null;
  const stamped = docRemovalFromMetadata(msg.toolData);
  if (stamped) return stamped;
  if (!msg.toolName?.startsWith("mcp_") || !msg.toolName.endsWith("__doc_remove")) return null;
  const inner = unwrapMcpResult(msg.content);
  if (!inner || inner.removed !== true) return null;
  return typeof inner.doc_id === "string" && inner.doc_id ? inner.doc_id : null;
}

/**
 * Dedupe a turn's documents by `doc_id`, keeping the LAST occurrence (a
 * `doc_move` after a `doc_write` supersedes the temporary name).
 *
 * The policy belongs to the turn, not to a row shape: live rows and a stub's
 * forwarded facts both land here, so splitting a run across a page boundary
 * cannot duplicate a card.
 */
export function dedupeDocs(docs: readonly DeliverableDoc[]): DeliverableDoc[] {
  const byId = new Map<string, DeliverableDoc>();
  for (const doc of docs) byId.set(doc.docId, doc);
  return [...byId.values()];
}

/**
 * Collect the documents a turn produced, deduped by `doc_id` keeping the LAST
 * occurrence.
 */
export function collectTurnDocs(messages: readonly ChatMessage[]): DeliverableDoc[] {
  const out: DeliverableDoc[] = [];
  for (const msg of messages) {
    const doc = parseDocToolResult(msg);
    if (doc) out.push(doc);
  }
  return dedupeDocs(out);
}