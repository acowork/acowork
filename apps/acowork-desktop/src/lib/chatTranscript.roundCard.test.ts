/**
 * ADR-135 D25 N3: the round's pending decision is docked on the surface that
 * owns the write entry — so the pick has to be the same one the round itself
 * would make (`pending` read, or a `waiting` park), and it has to be the newest.
 */
import { describe, expect, it } from "vitest";
import { activeRoundCard, type RunBlock, type TranscriptItem } from "./chatTranscript";
import type { BlockCard, ChatBlockEntry } from "./chatBlocks";
import type { ChatMessageRow } from "../stores/chatSessionStore";

const card: BlockCard = { kind: "ask_question", request_id: "r1", prompt: "which?" };

function roundRow(seq: number): ChatMessageRow {
  return { seq, kind: "execution_round", from: "a1", body: "", ts: 0, meta: {} } as ChatMessageRow;
}

function block(execSessionId: string, seqs: number[]): RunBlock {
  return {
    kind: "run",
    instanceId: "a1",
    execSessionId,
    anchorRow: roundRow(seqs[0]!),
    rounds: seqs.map((seq) => ({
      ref: `${execSessionId}|round-${seq}`,
      roundRow: roundRow(seq),
      showUserLine: true,
    })),
  };
}

function entry(ref: string, patch: Partial<ChatBlockEntry>): ChatBlockEntry {
  return {
    ref,
    agent_instance_id: "a1",
    agent_session_id: "s1",
    round_id: "round",
    status: "ok",
    projection: { round_id: "round", terminal: false, status: "in_progress" },
    ...patch,
  };
}

describe("activeRoundCard", () => {
  it("picks the newest round still offering a card", () => {
    const older = block("exec-1", [3]);
    const newer = block("exec-2", [9]);
    const items: TranscriptItem[] = [older, newer];
    const entries: Record<string, ChatBlockEntry | undefined> = {
      "exec-1|round-3": entry("exec-1|round-3", { projection: { round_id: "r", terminal: false, status: "waiting", card } }),
      "exec-2|round-9": entry("exec-2|round-9", { projection: { round_id: "r", terminal: false, status: "waiting", card } }),
    };

    const docked = activeRoundCard(items, entries);

    expect(docked?.round.ref).toBe("exec-2|round-9");
    expect(docked?.block).toBe(newer);
  });

  it("ignores a card on a round that already settled", () => {
    const only = block("exec-1", [4]);
    const entries: Record<string, ChatBlockEntry | undefined> = {
      "exec-1|round-4": entry("exec-1|round-4", {
        status: "ok",
        projection: { round_id: "r", terminal: true, status: "completed", card },
      }),
    };

    expect(activeRoundCard([only], entries)).toBeNull();
  });
});
