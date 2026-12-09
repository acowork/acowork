/**
 * ChatWorkspaceGrid — the grid state of the middle chat pane (design §3).
 *
 * Three columns, cards in the LEFT LIST'S order (see
 * `useChatWorkspaceEntries`), two card rows on screen by default; more chats
 * than that scroll the grid, never the cards (a card has no scrollbar at all).
 * `auto-rows-[minmax(240px,1fr)]` is what makes "two rows fill the pane" and
 * "a short card is still readable" the same rule: `fr` distributes the pane
 * height while the minimum keeps a card from collapsing when the list is long.
 *
 * No per-card, per-message event plumbing: a card is ONE click target
 * (design §7.6 — the grid must not scale listeners with messages).
 */
import { MiniChatCard } from "./MiniChatCard";
import type { ChatWorkspaceEntry } from "./useChatWorkspaceEntries";

export function ChatWorkspaceGrid({
  entries,
  onOpen,
}: {
  entries: ChatWorkspaceEntry[];
  onOpen: (entry: ChatWorkspaceEntry) => void;
}) {
  return (
    <div
      data-testid="chat-workspace-grid"
      className="min-h-0 flex-1 overflow-y-auto overflow-x-hidden p-3"
    >
      <div className="grid h-full auto-rows-[minmax(240px,1fr)] grid-cols-3 gap-3">
        {entries.map((entry) => (
          <MiniChatCard key={`${entry.kind}:${entry.id}`} entry={entry} onOpen={onOpen} />
        ))}
      </div>
    </div>
  );
}