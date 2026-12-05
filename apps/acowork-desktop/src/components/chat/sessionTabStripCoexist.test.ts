/**
 * Design 27 §6.1 — pinned Chat tab and open exec tabs share ONE strip.
 *
 * A clean-style half-cut briefly replaced the whole strip with a contact
 * `chat-who` header whenever chat was foreground, which hid every open
 * exec tab. This scan pins the coexistence contract: the strip always
 * renders `ScrollableTabBar`, never a chat-who swap.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { describe, expect, it } from "vitest";

const __dirname = dirname(fileURLToPath(import.meta.url));
const src = readFileSync(resolve(__dirname, "SessionTabBar.tsx"), "utf8");

describe("SessionTabBar coexistence (design 27 §6.1)", () => {
  it("always renders the scrollable tab strip with pinned chat + exec slots", () => {
    expect(src).toContain("<ScrollableTabBar");
    expect(src).toContain('data-chat-tab="pinned"');
    // Open exec sessions keep a place in the strip even while chat is active.
    expect(src).toContain("data-session-id={sessionId}");
    expect(src).toContain("openSessionIds.map");
  });

  it("does not swap the strip for a chat-who contact header", () => {
    expect(src).not.toContain("showChatWho");
    expect(src).not.toContain('data-testid="chat-who"');
  });
});
