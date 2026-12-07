/**
 * Locale-key parity for the ADR-124 surface, plus the dead-key half of the
 * `tools` table that nothing else enforces.
 *
 * `check-i18n.mjs` covers two things this file cannot (placeholder syntax and
 * `t("literal")` resolution) and misses two this file must:
 *   - **parity** — it enforces keys only in en / zh-CN and says so in its own
 *     header; ja / ko / zh-TW can silently lose a key and show English;
 *   - **dead keys** — a key nobody resolves is invisible to it, and a dead
 *     label is not harmless: `tools.mcp_install` outlived the tool it labelled
 *     and would have read as a live capability.
 *
 * The `tools.<name>.{running,done}` lookups are template literals in
 * [ExploreBlock.tsx](src/components/chat/ExploreBlock.tsx), so they are also
 * invisible to the static scan — `t` through a variable is the documented
 * hole. Hence the literal key names below.
 */
import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const LOCALES = ["en", "zh-CN", "zh-TW", "ja", "ko"] as const;

/** Keys this card added, and where each one is rendered from. */
const REQUIRED: Record<string, string> = {
  "tools.self_evolve.running": "the tool row while the call is in flight",
  "tools.self_evolve.done": "the tool row once the call returned",
  "skillsPanel.originPackage": "SkillOriginBadge, a skill shipped in the .bot",
  "skillsPanel.originInstance": "SkillOriginBadge, an agent-installed skill",
  // SubagentCompletedCard resolves these through `t(stateKey(state))` — a key
  // in a variable, invisible to the static scan. A missing one renders the raw
  // key on the card's outcome label.
  "subagentJobs.state.completed": "SubagentCompletedCard, a finished job",
  "subagentJobs.state.hardKilled": "SubagentCompletedCard, a job stopped at a guard",
  "subagentJobs.state.cancelled": "SubagentCompletedCard, a cancelled job",
  "subagentJobs.state.failed": "SubagentCompletedCard, a failed job",
  "subagentJobs.state.running": "SubagentCompletedCard, a job still running",
  "subagentJobs.state.unknown": "SubagentCompletedCard, a state this build does not know",
};

/** Keys whose tool no longer exists (ADR-124 D1) — a label with no caller. */
const REMOVED = [
  "tools.mcp_install.running",
  "tools.mcp_install.done",
  "tools.mcp_uninstall.running",
  "tools.mcp_uninstall.done",
];

type Json = Record<string, unknown>;

function load(loc: string): Json {
  return JSON.parse(
    readFileSync(resolve(__dirname, "locales", `${loc}.json`), "utf-8"),
  ) as Json;
}

function at(json: Json, path: string): unknown {
  return path
    .split(".")
    .reduce<unknown>(
      (acc, seg) =>
        acc && typeof acc === "object" ? (acc as Json)[seg] : undefined,
      json,
    );
}

describe.each(LOCALES)("%s.json", (loc) => {
  const json = load(loc);

  it("has every ADR-124 key, as a non-empty string", () => {
    for (const [path, why] of Object.entries(REQUIRED)) {
      const value = at(json, path);
      expect(typeof value, `${loc}: ${path} (${why})`).toBe("string");
      expect((value as string).trim().length, `${loc}: ${path} is empty`).toBeGreaterThan(0);
    }
  });

  it("carries no label for the two removed MCP tools", () => {
    for (const path of REMOVED) {
      expect(at(json, path), `${loc}: ${path} outlived its tool`).toBeUndefined();
    }
  });

  it("keeps its `tools` key set identical to en.json", () => {
    // A missing tool name is not cosmetic: ExploreBlock falls back to the raw
    // tool name, so the row would read `self_evolve` in the middle of prose.
    const flatten = (node: unknown, prefix: string): string[] =>
      node && typeof node === "object"
        ? Object.entries(node as Json).flatMap(([k, v]) =>
            flatten(v, prefix ? `${prefix}.${k}` : k),
          )
        : [prefix];
    expect(flatten(json.tools, "").sort()).toEqual(flatten(load("en").tools, "").sort());
  });
});