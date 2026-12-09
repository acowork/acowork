/**
 * An EXECUTION session's own log, as conversation lines.
 *
 * A pair has two kinds of foreground session, and the fullscreen strip switches
 * between them: the pinned Chat tab (the chat window — session scoping, block
 * reads, projections) and any execution session (the Runtime's `messages[]`,
 * which is what `ChatPanel` draws). A card is a mini fullscreen, so it must be
 * able to draw both; it cannot borrow the chat window for the second one,
 * because an execution session's log simply is not in a chat window.
 *
 * Layering: data model — rows in, plain values out. No store, no state.
 */
import type { ChatMessage } from "./types";
import type { ConversationMessage } from "./chatConversation";

/** What a bubble can say. Everything else in an exec log (tools, thoughts,
 *  explore stubs, system notices) is the fullscreen's block machinery, not a
 *  sentence somebody said. */
const SPEECH = new Set(["user", "assistant"]);

/** The session's log, oldest first, as the lines a card draws. */
export function execConversationMessages(
  messages: readonly ChatMessage[],
): ConversationMessage[] {
  const out: ConversationMessage[] = [];
  for (const m of messages) {
    if (!SPEECH.has(m.type)) continue;
    const text = (m.content ?? "").trim();
    if (!text) continue;
    out.push(
      m.type === "user"
        ? { kind: "user", key: `exec:${m.id}`, own: true, text, from: m.senderDisplayName ?? "" }
        : { kind: "reply", key: `exec:${m.id}`, own: false, text, from: m.senderDisplayName ?? "" },
    );
  }
  return out;
}