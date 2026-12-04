// @vitest-environment jsdom
/**
 * `summarizeToolCall` — the one line a tool row shows next to the tool label.
 *
 * Why these assertions exist (ADR-124 §5): `self_evolve` replaced the two
 * removed MCP tools, and a row that is fed a JSON `input` has nothing to fall
 * back on but the raw argument string — the exact defect the summary function
 * exists to prevent. So every one of the six actions gets its own expected
 * line, and the two removed tool names are asserted to no longer have a
 * branch of their own.
 *
 * The strings are locale-free technical fragments on purpose: the same shape
 * as the neighbouring `N items (M done)` / `METHOD url` branches. The
 * localized half of the row is the label above it, `tools.self_evolve.*`.
 */
import { describe, expect, it } from "vitest";
import { summarizeToolCall } from "./ExploreBlock";

/** A finished call — no `result`, so no counts are appended. */
const row = (params: Record<string, unknown>) => summarizeToolCall("self_evolve", params);

describe("summarizeToolCall — self_evolve (ADR-124, six actions)", () => {
  it("find names the kind and the query", () => {
    expect(row({ action: "find", query: "docling", kind: "mcp" })).toBe("Find MCP: docling");
    expect(row({ action: "find", query: "pdf", kind: "skill" })).toBe("Find skill: pdf");
    // `kind` omitted searches both — the row must not claim one of them.
    expect(row({ action: "find", query: "docling" })).toBe("Find: docling");
  });

  it("rename points at the new name", () => {
    expect(row({ action: "rename", name: "Rel" })).toBe("Rename → Rel");
  });

  it("install_mcp names the server, from `name` or an explicit spec", () => {
    expect(row({ action: "install_mcp", name: "docling" })).toBe("Install MCP docling");
    expect(
      row({ action: "install_mcp", spec: { name: "docling", transport: "stdio" } }),
    ).toBe("Install MCP docling");
  });

  it("uninstall_mcp names the server", () => {
    expect(row({ action: "uninstall_mcp", name: "docling" })).toBe("Uninstall MCP docling");
  });

  it("install_skill names the skill, falling back to the local path", () => {
    expect(row({ action: "install_skill", name: "pdf-tools", path: "D:/tmp/SKILL.md" })).toBe(
      "Install skill pdf-tools",
    );
    expect(row({ action: "install_skill", path: "D:/tmp/SKILL.md" })).toBe(
      "Install skill D:/tmp/SKILL.md",
    );
  });

  it("uninstall_skill names the skill", () => {
    expect(row({ action: "uninstall_skill", name: "pdf-tools" })).toBe(
      "Uninstall skill pdf-tools",
    );
  });

  it("never renders the raw JSON arguments", () => {
    for (const params of [
      { action: "find", query: "docling", kind: "mcp" },
      { action: "rename", name: "Rel" },
      { action: "install_mcp", name: "docling" },
      { action: "uninstall_mcp", name: "docling" },
      { action: "install_skill", name: "pdf-tools" },
      { action: "uninstall_skill", name: "pdf-tools" },
    ]) {
      const line = row(params);
      expect(line.length).toBeGreaterThan(0);
      expect(line).not.toContain("{");
      expect(line).not.toContain('"action"');
    }
  });

  it("an action this build does not know still shows something", () => {
    expect(row({ action: "future_action" })).toBe("future_action");
  });

  it("the removed MCP tools have no branch of their own any more", () => {
    // ADR-124 D1: `mcp_install` / `mcp_uninstall` are gone from the Runtime.
    // If a branch were still here, the row would claim an install for a tool
    // that cannot be called; the generic fallback (its `name` field) is the
    // honest answer for a historical transcript row.
    expect(summarizeToolCall("mcp_install", { name: "docling", transport: "stdio" })).toBe(
      "docling",
    );
    expect(summarizeToolCall("mcp_uninstall", { name: "docling" })).toBe("docling");
  });
});

describe("summarizeToolCall — file_read (offset/limit)", () => {
  it("renders offset+limit as an inclusive line window", () => {
    expect(
      summarizeToolCall("file_read", { path: "src/foo.rs", offset: 10, limit: 20 }),
    ).toBe("src/foo.rs (L10–L29)");
  });

  it("renders offset alone as an open-ended window", () => {
    expect(summarizeToolCall("file_read", { path: "a.rs", offset: 101 })).toBe(
      "a.rs (L101–…)",
    );
  });

  it("path-only shows just the path", () => {
    expect(summarizeToolCall("file_read", { path: "README.md" })).toBe("README.md");
  });

  it("still renders legacy start_line/end_line rows", () => {
    expect(
      summarizeToolCall("file_read", { path: "old.rs", start_line: 1, end_line: 50 }),
    ).toBe("old.rs (L1–L50)");
  });
});