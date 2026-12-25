/**
 * ADR-135 D25 / §9.10 R1: the chat surface's adapter onto `DelegationBubble`.
 *
 * A chat run IS one delegation (chat → execute): the parent row names a child
 * session, the child holds the work. `ChatExecutionBlock` drew that same fact
 * as a fold — steps, an action row, an answer bubble, an in-place reply box —
 * which is the grammar D25 N1 retired. What is left is the delegation itself:
 * the ADR-049 state word and the latest answer. Everything else lives in the
 * child and opens read-only (`ChildSessionView`), which the host owns.
 *
 * The state is the newest round's block read: `pending` is the only positive
 * evidence a round is still going (D9), and a round parked on a card is
 * waiting for the human instead (D8).
 */
import { DelegationBubble } from "./DelegationBubble";
import type { ChatBlockEntry } from "../../lib/chatBlocks";
import type { RunBlock } from "../../lib/chatTranscript";
import type { SubagentLiveStatus } from "../../stores/subagentCapsuleStore";

type Entries = Record<string, ChatBlockEntry | undefined>;

/** The newest round's read, in the ADR-049 state vocabulary. An unread round
 *  claims nothing about liveness — no evidence, no "running". */
export function runState(
  block: RunBlock,
  entries: Entries,
): SubagentLiveStatus {
  let entry: ChatBlockEntry | undefined;
  for (let i = block.rounds.length - 1; i >= 0 && !entry; i -= 1) {
    entry = entries[block.rounds[i]!.ref];
  }
  if (!entry) return "idle";
  if (entry.status === "pending") {
    return entry.projection?.card ? "waiting_approval" : "running";
  }
  if (entry.status !== "ok") return "failed";
  switch (entry.projection?.status) {
    case "in_progress":
      return "running";
    case "waiting":
      return "waiting_approval";
    case "failed":
    case "aborted":
    case "interrupted":
      return "failed";
    default:
      return "idle";
  }
}

/** The run's last word: the newest round that has actually spoken. A round
 *  still working has not answered yet, so it does not blank the one before it. */
export function latestAnswer(block: RunBlock, entries: Entries): string {
  for (let i = block.rounds.length - 1; i >= 0; i -= 1) {
    const body = entries[block.rounds[i]!.ref]?.projection?.answer?.body.trim();
    if (body) return body;
  }
  return "";
}

export interface ChatRunBubbleProps {
  block: RunBlock;
  /** Every round's block read (`useChatConversation().entries`). */
  entries: Entries;
  /** Opens the child transcript read-only; the host owns that overlay. */
  onOpen?: (instanceId: string, execSessionId: string) => void;
}

export function ChatRunBubble({ block, entries, onOpen }: ChatRunBubbleProps) {
  return (
    <DelegationBubble
      callee="execute"
      state={runState(block, entries)}
      summary={latestAnswer(block, entries)}
      onOpen={
        onOpen ? () => onOpen(block.instanceId, block.execSessionId) : undefined
      }
    />
  );
}
