import { describe, expect, it } from "vitest";
import { isInjectedNoticeRow } from "./messageOrigin";
import { convertConversationEntry } from "../stores/chatStore";
import type { ConversationEntry } from "./types";

/**
 * Regression: authorship was decided by notice *kind*
 * (`metadata.type === "shell_job_completed"`), so "is this human speech?" was
 * really "is this the shell completion we happen to have". Any future notice
 * kind (a budget warning, an inbound payload) would have rendered as a human
 * bubble carrying the human's sender name — the same class of defect that put a
 * shell notice into `<user_intent>` on the Runtime side.
 */
describe("isInjectedNoticeRow", () => {
  it("recognises a notice by its authorship name, whatever its kind", () => {
    expect(
      isInjectedNoticeRow({
        role: "user",
        metadata: { name: "system" },
      }),
    ).toBe(true);
    expect(
      isInjectedNoticeRow({
        role: "user",
        metadata: { name: "system", type: "something_new" },
      }),
    ).toBe(true);
  });

  it("leaves a human row alone", () => {
    expect(
      isInjectedNoticeRow({ role: "user", metadata: { turn_speaker: {} } }),
    ).toBe(false);
    expect(isInjectedNoticeRow({ role: "user", metadata: null })).toBe(false);
  });

  it("does not treat a system-role turn part as a notice", () => {
    // Attachments / context refs encode their authorship as the role itself.
    expect(
      isInjectedNoticeRow({
        role: "system",
        metadata: { name: "system", type: "attached_file" },
      }),
    ).toBe(false);
  });
});

function entry(
  role: string,
  metadata?: Record<string, unknown>,
): ConversationEntry {
  return {
    id: "m1",
    ts: "2026-12-06T02:00:00.000Z",
    role,
    content: "[shell job finished] job_id=sh-85 reason=exited",
    metadata,
  };
}

describe("convertConversationEntry — notice rows", () => {
  it("maps any notice to a system row, not just the shell completion", () => {
    const message = convertConversationEntry(
      entry("user", { name: "system", type: "budget_warning" }),
      "inst-1",
    );

    expect(message?.type).toBe("system");
  });

  it("keeps the shell completion's metadata so its card still renders", () => {
    const message = convertConversationEntry(
      entry("user", { name: "system", type: "shell_job_completed", job_id: "sh-85" }),
      "inst-1",
    );

    expect(message?.type).toBe("system");
    expect(message?.metadata?.type).toBe("shell_job_completed");
  });

  it("does not turn a human turn into a system row", () => {
    const message = convertConversationEntry(
      entry("user", { turn_speaker: { author: "nicholas" } }),
      "inst-1",
    );

    expect(message?.type).toBe("user");
  });
});