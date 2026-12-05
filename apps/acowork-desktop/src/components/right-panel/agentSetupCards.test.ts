import { describe, expect, it } from "vitest";

import { AGENT_SETUP_CARDS } from "./agentSetupCards";

describe("agentSetupCards", () => {
  it("keeps the migrated cards in the panel order", () => {
    expect(AGENT_SETUP_CARDS).toContain("promptsSkills");
    expect(AGENT_SETUP_CARDS).toContain("builtinTools");
    expect(AGENT_SETUP_CARDS).toContain("mcpServers");
  });

  it("lists agent info first", () => {
    expect(AGENT_SETUP_CARDS[0]).toBe("agentInfo");
  });
});
