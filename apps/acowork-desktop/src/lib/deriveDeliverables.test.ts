import { describe, it, expect } from "vitest";
import type { ChatMessage } from "./types";
import { withDerivedDeliverables, DeliverablesMemo } from "./deriveDeliverables";
import { DELIVERABLES_META_TYPE } from "./deliverableFiles";

let seq = 0;
function user(content = "do it"): ChatMessage {
  return { id: `u-${seq++}`, type: "user", content, timestamp: seq * 10 };
}
function assistant(content = "done"): ChatMessage {
  return { id: `a-${seq++}`, type: "assistant", content, timestamp: seq * 10 };
}
/** A tool_result carrying produced-file facts (snake_case, as the Runtime stamps). */
function fileResult(
  files: Array<{ workspace_id: string; rel_path: string; mime: string; bytes?: number; created?: boolean }>,
): ChatMessage {
  return {
    id: `t-${seq++}`,
    type: "tool_result",
    content: "Written",
    timestamp: seq * 10,
    toolName: "file_write",
    toolData: { produced: files },
  };
}
function docResult(docId: string, path: string, version = 1): ChatMessage {
  const inner = { status: "applied", doc_id: docId, name: path, path, version };
  return {
    id: `t-${seq++}`,
    type: "tool_result",
    content: JSON.stringify({ content: [{ type: "text", text: JSON.stringify(inner) }] }),
    timestamp: seq * 10,
    toolName: "mcp_doc__doc_write",
    toolStatus: "success",
  };
}
/** A `doc_remove` result that removed `docId`, as the Runtime stamps it. */
function docRemoval(docId: string): ChatMessage {
  return {
    id: `t-${seq++}`,
    type: "tool_result",
    content: "removed",
    timestamp: seq * 10,
    toolName: "mcp_doc__doc_remove",
    toolStatus: "success",
    toolData: { doc_removed: { doc_id: docId } },
  };
}
/** A persisted deliverables row as it reaches the derivation: `metadata` is the
 *  row's identity and `deliverables` the typed payload ingest filled in. */
function persistedRow(files: unknown[]): ChatMessage {
  return {
    id: `legacy-${seq++}`,
    type: "system",
    content: "",
    timestamp: seq * 10,
    metadata: { type: DELIVERABLES_META_TYPE },
    deliverables: {
      files: (files as Array<Record<string, unknown>>).map((f) => ({
        workspaceId: String(f.workspace_id),
        relPath: String(f.rel_path),
        mime: String(f.mime),
        bytes: Number(f.bytes ?? 0),
      })),
      docs: [],
    },
  };
}
const png = { workspace_id: "ws", rel_path: "shot.png", mime: "image/png", bytes: 10, created: true };
const md = { workspace_id: "ws", rel_path: "report.md", mime: "text/markdown", bytes: 20, created: true };

describe("withDerivedDeliverables", () => {
  it("synthesizes a banner from produced files at turn end", () => {
    const msgs = [user(), fileResult([png, md]), assistant()];
    const out = withDerivedDeliverables(msgs);
    const row = out[out.length - 1];
    expect(row.type).toBe("system");
    expect(row.metadata?.type).toBe(DELIVERABLES_META_TYPE);
    expect(row.deliverables?.files).toHaveLength(2);
  });

  it("excludes rewrites (created === false)", () => {
    const rewrite = { ...md, created: false };
    const out = withDerivedDeliverables([user(), fileResult([rewrite]), assistant()]);
    // No deliverable → no synthetic row, original reference preserved.
    expect(out).toHaveLength(3);
    expect(out.some((m) => m.metadata?.type === DELIVERABLES_META_TYPE)).toBe(false);
  });

  it("derives a doc-only banner (no workspace files)", () => {
    const out = withDerivedDeliverables([user(), docResult("doc-1", "p/方案.md"), assistant()]);
    const row = out[out.length - 1];
    expect(row.deliverables?.files).toHaveLength(0);
    expect(row.deliverables?.docs).toHaveLength(1);
  });

  it("drops a doc the same turn removed (write-then-remove)", () => {
    // The card the user reported: `_probe-perm.md`, written to probe permissions
    // and removed 50s later. Its `doc_write` fact stays on the log, so only the
    // `doc_removed` fact can retire the card.
    const out = withDerivedDeliverables([
      user(),
      docResult("doc-1", "研发/_probe.md"),
      docRemoval("doc-1"),
      assistant(),
    ]);
    expect(out.some((m) => m.metadata?.type === DELIVERABLES_META_TYPE)).toBe(false);
    expect(out.some((m) => m.toolName === "mcp_doc__doc_remove")).toBe(true); // row kept
  });

  it("keeps the docs the turn did not remove", () => {
    const out = withDerivedDeliverables([
      user(),
      docResult("doc-1", "研发/_probe.md"),
      docResult("doc-2", "研发/real.md"),
      docRemoval("doc-1"),
      assistant(),
    ]);
    const row = out[out.length - 1];
    expect(row.deliverables?.docs.map((d) => d.docId)).toEqual(["doc-2"]);
  });

  it("preserves a legacy row and attaches derived docs", () => {
    const legacy = persistedRow([{ workspace_id: "ws", rel_path: "old.png", mime: "image/png", bytes: 1 }]);
    const out = withDerivedDeliverables([user(), legacy, docResult("doc-1", "p/x.md"), assistant()]);
    const rows = out.filter((m) => m.metadata?.type === DELIVERABLES_META_TYPE);
    expect(rows).toHaveLength(1); // not duplicated
    expect(rows[0].id).toBe(legacy.id); // legacy kept
    expect(rows[0].deliverables?.files).toHaveLength(1);
    expect(rows[0].deliverables?.docs).toHaveLength(1);
  });

  it("preserves array identity when nothing is produced", () => {
    const msgs = [user(), assistant()];
    expect(withDerivedDeliverables(msgs)).toBe(msgs);
  });

  it("caps images at 8", () => {
    const many = Array.from({ length: 12 }, (_, i) => ({ ...png, rel_path: `s${i}.png` }));
    const out = withDerivedDeliverables([user(), fileResult(many), assistant()]);
    const row = out[out.length - 1];
    expect(row.deliverables?.files).toHaveLength(8);
  });

  it("gives each turn its own banner", () => {
    const out = withDerivedDeliverables([
      user("first"), fileResult([png]), assistant(),
      user("second"), docResult("doc-2", "p/y.md"), assistant(),
    ]);
    const rows = out.filter((m) => m.metadata?.type === DELIVERABLES_META_TYPE);
    expect(rows).toHaveLength(2);
    expect(rows[0].deliverables?.files).toHaveLength(1);
    expect(rows[1].deliverables?.docs).toHaveLength(1);
  });

  it("dedupes files by coordinates", () => {
    const out = withDerivedDeliverables([user(), fileResult([png, png]), assistant()]);
    const row = out[out.length - 1];
    expect(row.deliverables?.files).toHaveLength(1);
  });

  it("subtracts coordinates revoked at turn end and strips the revocation row", () => {
    const revocation: ChatMessage = {
      id: `rev-${seq++}`,
      type: "system",
      content: "",
      timestamp: seq * 10,
      metadata: {
        type: "artifact_revocations",
        revoked: [{ workspace_id: "ws", rel_path: "shot.png" }],
      },
    };
    const out = withDerivedDeliverables([
      user(),
      fileResult([png, md]),
      revocation,
      assistant(),
    ]);
    // Revocation row itself must not survive into the rendered turn.
    expect(out.some((m) => m.metadata?.type === "artifact_revocations")).toBe(false);
    const row = out[out.length - 1];
    expect(row.metadata?.type).toBe(DELIVERABLES_META_TYPE);
    expect(row.deliverables?.files).toEqual([
      expect.objectContaining({ relPath: "report.md" }),
    ]);
  });

  it("synthesizes no banner when every produced file was revoked", () => {
    const revocation: ChatMessage = {
      id: `rev-${seq++}`,
      type: "system",
      content: "",
      timestamp: seq * 10,
      metadata: {
        type: "artifact_revocations",
        revoked: [{ workspace_id: "ws", rel_path: "shot.png" }],
      },
    };
    const msgs = [user(), fileResult([png]), revocation, assistant()];
    const out = withDerivedDeliverables(msgs);
    expect(out.some((m) => m.metadata?.type === DELIVERABLES_META_TYPE)).toBe(false);
    expect(out.some((m) => m.metadata?.type === "artifact_revocations")).toBe(false);
  });

  it("subtracts revocations from a legacy deliverables row", () => {
    const legacy = persistedRow([
      { workspace_id: "ws", rel_path: "shot.png", mime: "image/png", bytes: 10 },
      { workspace_id: "ws", rel_path: "report.md", mime: "text/markdown", bytes: 20 },
    ]);
    const revocation: ChatMessage = {
      id: `rev-${seq++}`,
      type: "system",
      content: "",
      timestamp: seq * 10,
      metadata: {
        type: "artifact_revocations",
        revoked: [{ workspace_id: "ws", rel_path: "shot.png" }],
      },
    };
    const out = withDerivedDeliverables([user(), legacy, revocation, assistant()]);
    expect(out.some((m) => m.metadata?.type === "artifact_revocations")).toBe(false);
    const row = out.find((m) => m.metadata?.type === DELIVERABLES_META_TYPE);
    expect(row?.id).toBe(legacy.id);
    expect(row?.deliverables?.files).toEqual([
      expect.objectContaining({ relPath: "report.md" }),
    ]);
  });

  it("removes a legacy row when every file was revoked", () => {
    const legacy = persistedRow([
      { workspace_id: "ws", rel_path: "shot.png", mime: "image/png", bytes: 10 },
    ]);
    const revocation: ChatMessage = {
      id: `rev-${seq++}`,
      type: "system",
      content: "",
      timestamp: seq * 10,
      metadata: {
        type: "artifact_revocations",
        revoked: [{ workspace_id: "ws", rel_path: "shot.png" }],
      },
    };
    const out = withDerivedDeliverables([user(), legacy, revocation, assistant()]);
    expect(out.some((m) => m.metadata?.type === DELIVERABLES_META_TYPE)).toBe(false);
    expect(out.some((m) => m.id === legacy.id)).toBe(false);
  });
});
describe("DeliverablesMemo identity stability", () => {
  const png = { workspace_id: "w", rel_path: "a.png", mime: "image/png", bytes: 10, created: true };

  it("returns the same array reference when re-resolving identical rows", () => {
    const memo = new DeliverablesMemo();
    const rows = [user(), fileResult([png]), assistant()];
    const first = memo.resolve(rows);
    const second = memo.resolve(rows);
    expect(second).toBe(first);
  });

  it("keeps identity when the input array is rebuilt but the rows are the same references", () => {
    const memo = new DeliverablesMemo();
    const rows = [user(), fileResult([png]), assistant()];
    const first = memo.resolve(rows);
    // The adapter rebuilds the merged array on every stream delta; the element
    // references are what must stay stable, not the container.
    const second = memo.resolve([...rows]);
    expect(second).toBe(first);
  });

  it("keeps a historical banner's object identity when a later turn changes", () => {
    const memo = new DeliverablesMemo();
    const turn1 = [user("one"), fileResult([png]), assistant()];
    const first = memo.resolve(turn1);
    const banner1 = first[first.length - 1];
    // A second turn streams in; turn1's rows are untouched references.
    const turn2 = [user("two"), fileResult([{ ...png, rel_path: "b.png" }]), assistant()];
    const second = memo.resolve([...turn1, ...turn2]);
    const banner1Again = second.find((m) => m.id === banner1.id);
    expect(banner1Again).toBe(banner1);
    expect(second).not.toBe(first);
  });

  it("produces a new banner when the turn's produced facts change", () => {
    const memo = new DeliverablesMemo();
    const u = user();
    const a = assistant();
    const first = memo.resolve([u, fileResult([png]), a]);
    const changed = memo.resolve([u, fileResult([{ ...png, rel_path: "different.png" }]), a]);
    expect(changed).not.toBe(first);
    expect(changed[changed.length - 1]).not.toBe(first[first.length - 1]);
  });

  it("returns the original array untouched when no turn has a deliverable", () => {
    const memo = new DeliverablesMemo();
    const rows = [user(), assistant()];
    expect(memo.resolve(rows)).toBe(rows);
  });
});