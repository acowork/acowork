/**
 * Chat-tree leaves must route the center pane back to chat.
 *
 * L1 sections stay expanded across views (Docs/Apps can be foreground while
 * Chat's nest is still open). Selecting a bot / group / DM used to update
 * selection only — the user stayed stuck on Docs/Apps with no chat UI.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { describe, expect, it } from "vitest";

const __dirname = dirname(fileURLToPath(import.meta.url));
const agentList = readFileSync(resolve(__dirname, "AgentList.tsx"), "utf8");
const userList = readFileSync(resolve(__dirname, "..", "user-list", "UserList.tsx"), "utf8");

describe("chat leaf → chat pane", () => {
  it("AgentList defines showChatPane and uses it on bot / group select", () => {
    expect(agentList).toContain("const showChatPane");
    expect(agentList).toContain('onViewChange?.("chat")');
    expect(agentList).toMatch(/showChatPane\(\);\s*\n\s*selectAgent\(id\)/);
    expect(agentList).toMatch(/showChatPane\(\);\s*\n\s*if \(selectedAgentId\) selectAgent\(null\);/);
  });

  it("UserList DM open requests the chat nav view", () => {
    expect(userList).toContain('requestNavView("chat")');
  });
});
