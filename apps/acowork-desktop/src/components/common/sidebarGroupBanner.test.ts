/**
 * Chat L2 group headers (node / groups / Users) share one transparent row.
 *
 * clean-style contract:
 *   1. No capsule fill (`bg-panel-block` / inset band) — transparent like L1.
 *   2. Same padding + 20px icon slot as L1 TreeSectionHeader so icon / label /
 *      chevron share one vertical centre.
 *   3. All three call sites go through the shared constants.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
  SIDEBAR_GROUP_BANNER_CN,
  SIDEBAR_GROUP_HEADER_BTN_CN,
  SIDEBAR_GROUP_HEADER_ICON_CN,
  TREE_NEST_CN,
} from "./sidebarGroupBanner";

const __dirname = dirname(fileURLToPath(import.meta.url));
const read = (rel: string) => readFileSync(resolve(__dirname, rel), "utf8");

const AGENT_LIST = read("../agent-list/AgentList.tsx");
const USER_LIST = read("../user-list/UserList.tsx");

describe("sidebar group banners (clean-style L2)", () => {
  it("is transparent — no capsule fill or inset band", () => {
    expect(SIDEBAR_GROUP_BANNER_CN).not.toContain("bg-panel-block");
    expect(SIDEBAR_GROUP_BANNER_CN).not.toMatch(/\bm-px\b/);
    expect(SIDEBAR_GROUP_BANNER_CN).not.toMatch(/\bborder\b/);
    expect(SIDEBAR_GROUP_BANNER_CN).toContain("flex");
    expect(SIDEBAR_GROUP_BANNER_CN).toContain("items-center");
  });

  it("matches L1 tree-header padding and icon slot", () => {
    expect(SIDEBAR_GROUP_HEADER_BTN_CN).toContain("px-2");
    expect(SIDEBAR_GROUP_HEADER_BTN_CN).toContain("h-8");
    expect(SIDEBAR_GROUP_HEADER_BTN_CN).toContain("items-center");
    expect(SIDEBAR_GROUP_HEADER_BTN_CN).toContain("gap-1.5");
    expect(SIDEBAR_GROUP_HEADER_BTN_CN).toContain("leading-none");
    expect(SIDEBAR_GROUP_HEADER_ICON_CN).toContain("h-[26px]");
    expect(SIDEBAR_GROUP_HEADER_ICON_CN).toContain("w-[26px]");
  });

  it("nests L2/L3 with a readable indent step", () => {
    expect(TREE_NEST_CN).toBe("pl-3");
    expect(AGENT_LIST).toContain("TREE_NEST_CN");
    expect(USER_LIST).toContain("TREE_NEST_CN");
  });

  it("AgentList and UserList use the shared header tokens", () => {
    expect(AGENT_LIST).toContain("SIDEBAR_GROUP_BANNER_CN");
    expect(AGENT_LIST).toContain("SIDEBAR_GROUP_HEADER_BTN_CN");
    expect(AGENT_LIST).toContain("SIDEBAR_GROUP_HEADER_ICON_CN");
    expect(USER_LIST).toContain("SIDEBAR_GROUP_BANNER_CN");
    expect(USER_LIST).toContain("SIDEBAR_GROUP_HEADER_BTN_CN");
    expect(USER_LIST).toContain("SIDEBAR_GROUP_HEADER_ICON_CN");
  });
});
