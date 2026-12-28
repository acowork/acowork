/**
 * ADR-135 D25 / §9.10 R1: the chat surface's adapter onto `DelegationBubble`.
 *
 * A chat run IS one delegation (chat → execute): the parent row names a child
 * session, the child holds the work. `ChatExecutionBlock` drew that same fact
 * as a fold — steps, an action row, an answer bubble, an in-place reply box —
 * which is the grammar D25 N1 retired. What is left is the delegation itself:
 * the ADR-049 state word and the latest answer. Opening the run jumps to the
 * primary agent's Execute Session tab (`setMode("exec")` + `openSession`);
 * read-only capsules are Execute → Worker only.
 *
 * The state is the newest round's block read: `pending` is the only positive
 * evidence a round is still going (D9), and a round parked on a card is
 * waiting for the human instead (D8). A human stop is `interrupted`, not
 * `failed` — the run has a transcript, it just did not finish.
 */
import { DelegationBubble } from "./DelegationBubble";
import { useAgentStore } from "../../stores/agentStore";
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
    case "aborted":
    case "interrupted":
      return "interrupted";
    case "failed":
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
  /** Jump to this run's primary Execute Session tab. `label` is the run's
   *  final answer prefix (kept for callers that still title a capsule). */
  onOpen?: (instanceId: string, execSessionId: string, label?: string) => void;
}

export function ChatRunBubble({ block, entries, onOpen }: ChatRunBubbleProps) {
  const agent = useAgentStore((s) => s.agents[block.instanceId]?.meta);
  const answer = latestAnswer(block, entries);
  return (
    <DelegationBubble
      // Fallback only — the title row prefers the bot's name + role.
      callee="execute"
      state={runState(block, entries)}
      summary={answer}
      avatar={{
        agentId: block.instanceId,
        displayName: agent?.name,
        role: agent?.role,
        avatarUrl: agent?.avatar,
        builtinAvatarId: agent?.builtin_avatar ?? null,
        version: agent?.version,
      }}
      onOpen={
        onOpen
          ? () => onOpen(block.instanceId, block.execSessionId, answer || undefined)
          : undefined
      }
    />
  );
}
