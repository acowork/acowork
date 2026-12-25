/**
 * The conversation model's own contract: what the surfaces are allowed to
 * DISAGREE about (how much they draw) is nothing, because the shape comes from
 * here. Every case below is a bug the card actually shipped.
 */
import { describe, expect, it } from "vitest";
import {
  conversationMessages,
  latestSession,
  roundRefsOf,
  scopeToSession,
  TAIL_ROUNDS,
  type ConversationRow,
} from "./chatConversation";
import { buildTranscriptItems } from "./chatTranscript";
import type { ChatBlockEntry } from "./chatBlocks";

const ME = "user-me";

/** The conversation is derived from the FOLD, never from raw rows: a human
 *  sentence that a run block claims is drawn by that block, and a projection-only
 *  question (an ORIGIN round) exists nowhere else. These call sites go through
 *  the same fold the surfaces use, so what is asserted here is the real path. */
function conv(
  rows: ConversationRow[],
  entries: Record<string, ChatBlockEntry>,
  opts: { me?: string | null } = {},
) {
  const { items } = buildTranscriptItems(
    rows as never,
    (r) => String(r.seq),
    (b) => `${b.instanceId}|${b.execSessionId}`,
  );
  return conversationMessages(items, entries, opts);
}

function round(
  seq: number,
  exec: string,
  inReplyTo = "",
  roundId = `r${seq}`,
): ConversationRow {
  return {
    seq,
    from: "agent-1",
    kind: "execution_round",
    body: "",
    meta: {
      message_id: `round:${exec}|${roundId}`,
      agent_instance_id: "agent-1",
      agent_session_id: exec,
      round_id: roundId,
      in_reply_to: inReplyTo,
    },
  };
}

function message(seq: number, kind: "user_message" | "agent_message", from: string): ConversationRow {
  return { seq, from, kind, body: `m${seq}`, meta: { message_id: `m${seq}` } };
}

function block(
  ref: string,
  answer: string,
  user?: { body: string; speaker?: { origin: "human" | "agent"; author: string } },
): Record<string, ChatBlockEntry> {
  return {
    [ref]: {
      ref,
      agent_instance_id: "agent-1",
      agent_session_id: "exec-1",
      round_id: "r1",
      status: "ok",
      projection: {
        round_id: "r1",
        user: user ? { body: user.body, ts: "t", speaker: user.speaker } : null,
        answer: answer ? { body: answer, ts: "t" } : null,
        terminal: true,
        status: "completed",
      },
    },
  };
}

describe("conversationMessages", () => {
  it("draws the newest round's projection question, and never doubles a named row's", () => {
    // A turn composed in the execution view writes no `user_message` row: the
    // sentence lives only in `projection.user`, so the card must still say it.
    // A round that names its row (`in_reply_to`) already has that row drawn
    // above it and must not be projected a second time.
    //
    // ONE session, two rounds: the card stands for the session, so its newest
    // round is the one it narrates. The older round's question and answer are
    // the card's drill-down, not two more lines of the chat — that flattening is
    // what turned a 48-round session into 48 bubbles on the card and one block
    // on the fullscreen.
    const rows = [round(1, "exec-1"), message(2, "user_message", ME), round(3, "exec-1", "m2", "r3")];
    const entries = { ...block("agent-1|exec-1|r1", "答一", { body: "问一" }), ...block("agent-1|exec-1|r3", "答二", { body: "问二" }) };
    const said = conv(rows, entries, { me: ME }).map((m) => m.text);
    // The run sits where the exchange STARTED (chatTranscript's anchor rule) and
    // speaks for its newest round, so its line is listed before a question the
    // human typed later; the row itself is said exactly once, from the row
    // (ADR-135 D25: the run no longer narrates the question it is named by).
    expect(said).toEqual(["答二", "m2"]);
    expect(said).not.toContain("问一");
  });

  it("says the session's newest ANSWER when its newest round has none yet", () => {
    // The normal live state: round 2 is being worked on, so its projection has a
    // question and no answer. Narrating ONLY the newest round drew the card as a
    // title, a round count and no body — the agent appeared to have said nothing
    // — which is what "卡片只显示用户消息" was.
    const rows = [round(1, "exec-1", "", "r1"), round(2, "exec-1", "", "r2")];
    const entries = {
      ...block("agent-1|exec-1|r1", "上一轮的回答"),
      ...block("agent-1|exec-1|r2", ""),
    };
    const run = conv(rows, entries, { me: ME }).filter((m) => m.kind === "run");
    expect(run.map((m) => (m.kind === "run" ? m.text : ""))).toEqual(["上一轮的回答"]);
    // The count and the name still speak about the whole session.
    expect(run.map((m) => (m.kind === "run" ? m.rounds : 0))).toEqual([2]);
  });

  it("reads a bounded tail of a long session, not one ref and not 48", () => {
    // One ref was the bug above; every ref was 48 requests to draw one line.
    const rows = Array.from({ length: 48 }, (_, i) => round(i + 1, "exec-1", "", `r${i + 1}`));
    const { items } = buildTranscriptItems(
      rows as never,
      (r) => String(r.seq),
      (b) => `${b.instanceId}|${b.execSessionId}`,
    );
    const refs = roundRefsOf(items);
    expect(refs).toHaveLength(TAIL_ROUNDS);
    expect(refs[refs.length - 1]).toBe("agent-1|exec-1|r48");
  });

  it("puts a question on the side of who asked it", () => {
    const own = conv([round(1, "exec-1")], block("agent-1|exec-1|r1", "a", { body: "我问的" }), { me: ME })[0]!;
    expect(own.own).toBe(true);
    const other = conv(
      [round(1, "exec-1")],
      block("agent-1|exec-1|r1", "a", {
        body: "他问的",
        speaker: { origin: "human", author: "user-other" },
      }),
      { me: ME },
    )[0]!;
    expect(other.own).toBe(false);
    expect(other.from).toBe("user-other");
  });

  it("names the ANSWERER by the round's own agent, not by the row's `from`", () => {
    const said = conv(
      [{ ...round(1, "exec-1"), from: "" }],
      block("agent-1|exec-1|r1", "答完了"),
      { me: ME },
    );
    expect(said).toHaveLength(1);
    expect(said[0]!.from).toBe("agent-1");
  });

  it("keeps a group's other members' messages off the reader's side", () => {
    const said = conv(
      [message(1, "user_message", "user-other"), message(2, "user_message", ME)],
      {},
      { me: ME },
    );
    expect(said.map((m) => m.own)).toEqual([false, true]);
  });
});

describe("session scoping", () => {
  const rows = [
    message(1, "user_message", ME),
    round(2, "exec-7", "m1"),
    message(3, "user_message", ME),
    round(4, "exec-8", "m3"),
  ];

  it("opens on the newest run's session", () => {
    expect(latestSession(rows)).toBe("exec-8");
  });

  it("keeps one session's rounds and the questions they answer", () => {
    expect(scopeToSession(rows, "exec-8").map((r) => r.seq)).toEqual([3, 4]);
    expect(scopeToSession(rows, "exec-7").map((r) => r.seq)).toEqual([1, 2]);
  });

  it("keeps a question no round has answered yet", () => {
    // The send path writes the human's row BEFORE the round that answers it
    // exists, so "unanswered" must not mean "another session's". Dropping it
    // left the card on the previous exchange: the message the reader had just
    // typed was the one row the card refused to draw.
    const justSent = [...rows, message(5, "user_message", ME)];
    expect(scopeToSession(justSent, "exec-8").map((r) => r.seq)).toEqual([3, 4, 5]);
  });
});