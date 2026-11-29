/**
 * The stub → `ChatMessage` conversion must carry the run's forwarded artifact
 * facts (`exploreStub.facts`), and must not invent them.
 *
 * This is the seam the history-page banner depends on: the Runtime forwards the
 * facts on `metadata.facts` (t-01412679 projection), and `deriveDeliverables`
 * reads them off `exploreStub.facts`. If this conversion drops them, the banner
 * silently disappears from every reloaded session — with no error anywhere,
 * which is exactly how the bug that motivated the field shipped.
 *
 * Covered here: the passthrough, the absence case (older Runtime), and the
 * malformed-element case (one bad element must not poison the whole run, nor
 * reach the renderer).
 */
import { describe, it, expect } from "vitest";
import { convertConversationEntry } from "./chatStore";
import { withDerivedDeliverables } from "../lib/deriveDeliverables";
import { DELIVERABLES_META_TYPE } from "../lib/deliverableFiles";
import type { ConversationEntry, ChatMessage } from "../lib/types";

const AGENT = "com.test.Agent";

function stubEntry(metadata: Record<string, unknown>): ConversationEntry {
  return {
    id: "run-first-row",
    ts: "2026-01-01T12:00:00.000Z",
    role: "assistant",
    content: "",
    kind: "explore_stub",
    metadata,
  } as unknown as ConversationEntry;
}

const doc = { doc_id: "doc-abc", path: "研发/纪要.md", name: "纪要", version: 2 };
const produced = [
  { workspace_id: "ws", rel_path: "shot.png", mime: "image/png", bytes: 10, created: true },
];

describe("explore_stub conversion — artifact facts", () => {
  it("carries the forwarded facts verbatim", () => {
    const msg = convertConversationEntry(
      stubEntry({
        start: 1,
        end: 6,
        raw_count: 5,
        steps: 3,
        tools: ["bash"],
        facts: [{ tool_name: "x", tool_call_id: "c1", doc }, { tool_name: "y", produced }],
      }),
      AGENT,
    );
    expect(msg?.type).toBe("explore_stub");
    const facts = msg?.exploreStub?.facts;
    expect(facts).toHaveLength(2);
    expect(facts?.[0].doc).toEqual(doc);
    expect(facts?.[1].produced).toEqual(produced);
  });

  it("leaves facts undefined when the Runtime sent none (version skew)", () => {
    const msg = convertConversationEntry(
      stubEntry({ start: 1, end: 4, raw_count: 3, steps: 2, tools: ["bash"] }),
      AGENT,
    );
    expect(msg?.exploreStub?.facts).toBeUndefined();
  });

  it("drops malformed elements instead of failing the whole run", () => {
    const msg = convertConversationEntry(
      stubEntry({
        start: 1,
        end: 4,
        raw_count: 3,
        steps: 2,
        tools: [],
        facts: [null, "junk", { doc }],
      }),
      AGENT,
    );
    const facts = msg?.exploreStub?.facts;
    expect(facts).toHaveLength(1);
    expect(facts?.[0].doc).toEqual(doc);
  });

  it("closes the chain: a wire stub row ends up as a rendered banner", () => {
    // The two halves are tested separately (this file: wire → ChatMessage;
    // deriveDeliverables.transport: ChatMessage → banner). This case exists so a
    // rename on either side of that seam cannot leave both halves green while
    // the product shows nothing — the exact shape of the bug being fixed.
    const rows: ChatMessage[] = [
      { id: "u1", type: "user", content: "写个纪要", timestamp: 1 },
      convertConversationEntry(
        stubEntry({
          start: 1,
          end: 6,
          raw_count: 5,
          steps: 3,
          tools: ["bash"],
          facts: [{ tool_name: "x", tool_call_id: "c1", doc }, { tool_name: "y", produced }],
        }),
        AGENT,
      ) as ChatMessage,
      { id: "a1", type: "assistant", content: "好了", timestamp: 3 },
    ];
    const banner = withDerivedDeliverables(rows).find(
      (m) => m.metadata?.type === DELIVERABLES_META_TYPE,
    );
    expect(banner, "a reloaded turn must keep its deliverables row").toBeTruthy();
    // Typed payload, not the stored shape: the same field a persisted row is
    // rehydrated into at ingest, so the renderer reads one shape only.
    expect(banner?.deliverables?.files).toHaveLength(1);
    expect(banner?.deliverables?.docs).toHaveLength(1);
  });
});
