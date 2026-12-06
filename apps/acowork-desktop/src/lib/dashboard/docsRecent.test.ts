import { describe, expect, it } from "vitest";
import { walkRecentDocs } from "./docsRecent";
import type { DocMeta, DocTreeNode } from "../doc-types";

function file(docId: string, name: string, updatedAt: string, ext: string | null = null): DocMeta {
  return {
    doc_id: docId,
    name,
    version: 1,
    created_at: updatedAt,
    updated_at: updatedAt,
    deleted: false,
    ext,
  } as DocMeta;
}

function node(path: string, files: DocMeta[], dirs: string[]): DocTreeNode {
  return {
    dir_id: path || "root",
    name: path || "root",
    path,
    files,
    dirs: dirs.map((id) => ({ dir_id: id, name: id })) as DocTreeNode["dirs"],
  };
}

const NOW = new Date("2026-03-05T12:00:00").getTime();
const TODAY = "2026-03-05T09:00:00";
const YESTERDAY = "2026-03-04T09:00:00";

describe("walkRecentDocs", () => {
  it("collects only documents touched today, with their library path", async () => {
    const trees: Record<string, DocTreeNode> = {
      "dir-lib": node("", [file("doc-a", "today", TODAY)], ["dir-sub"]),
      "dir-sub": node("研发", [file("doc-b", "old", YESTERDAY)], []),
    };
    const result = await walkRecentDocs(async (id) => trees[id], ["dir-lib"], NOW);
    expect(result.rows.map((r) => r.docId)).toEqual(["doc-a"]);
    expect(result.rows[0].path).toBe("today.md");
    expect(result.truncated).toBe(false);
    expect(result.dirsScanned).toBe(2);
  });

  it("uses the file extension in the path instead of assuming markdown", async () => {
    const trees = {
      "dir-lib": node("研发", [file("doc-pdf", "spec", TODAY, "pdf")], []),
    };
    const result = await walkRecentDocs(async (id) => trees[id], ["dir-lib"], NOW);
    expect(result.rows[0].path).toBe("研发/spec.pdf");
  });

  it("walks nested directories and sorts newest first", async () => {
    const trees: Record<string, DocTreeNode> = {
      "dir-lib": node("", [], ["dir-a"]),
      "dir-a": node("研发", [], ["dir-b"]),
      "dir-b": node("研发/子", [file("doc-b", "b", "2026-03-05T10:00:00")], []),
    };
    const treesWithA = {
      ...trees,
      "dir-a": { ...trees["dir-a"], files: [file("doc-a", "a", "2026-03-05T11:00:00")] },
    };
    const result = await walkRecentDocs(async (id) => treesWithA[id], ["dir-lib"], NOW);
    expect(result.rows.map((r) => r.docId)).toEqual(["doc-a", "doc-b"]);
  });

  it("stops at the directory cap and says so instead of reporting a complete count", async () => {
    const trees: Record<string, DocTreeNode> = {
      "dir-lib": node("", [], ["dir-1", "dir-2", "dir-3"]),
    };
    for (const id of ["dir-1", "dir-2", "dir-3"]) {
      trees[id] = node(id, [], []);
    }
    const result = await walkRecentDocs(async (id) => trees[id], ["dir-lib"], NOW, {
      maxDirs: 2,
      concurrency: 1,
    });
    expect(result.truncated).toBe(true);
    expect(result.dirsScanned).toBe(2);
  });

  it("keeps going when one subtree cannot be fetched", async () => {
    const trees: Record<string, DocTreeNode> = {
      "dir-lib": node("", [file("doc-a", "a", TODAY)], ["dir-broken"]),
    };
    const result = await walkRecentDocs(
      async (id) => {
        if (id === "dir-broken") throw new Error("boom");
        return trees[id];
      },
      ["dir-lib"],
      NOW,
    );
    expect(result.rows.map((r) => r.docId)).toEqual(["doc-a"]);
  });

  it("visits each directory once even when two parents point at it", async () => {
    const visited: string[] = [];
    const trees: Record<string, DocTreeNode> = {
      root: node("", [], ["dir-a", "dir-b"]),
      "dir-a": node("a", [], ["dir-shared"]),
      "dir-b": node("b", [], ["dir-shared"]),
      "dir-shared": node("shared", [], []),
    };
    await walkRecentDocs(
      async (id) => {
        visited.push(id);
        return trees[id];
      },
      ["root"],
      NOW,
      { concurrency: 1 },
    );
    expect(visited.filter((id) => id === "dir-shared")).toHaveLength(1);
  });
});