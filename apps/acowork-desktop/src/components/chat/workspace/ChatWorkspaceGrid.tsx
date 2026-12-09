/**
 * ChatWorkspaceGrid — the grid state of the middle chat pane (design §3).
 *
 * Three columns, cards in the LEFT LIST'S order (see
 * `useChatWorkspaceEntries`), two card rows (6 cards) on screen; more chats
 * than that scroll the grid, never the cards (a card has no scrollbar at all).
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
      className="min-h-0 flex-1 overflow-y-auto overflow-x-hidden px-8 py-4"
    >
      {/* A row is 360px, never a share of the pane: `1fr` shrank every card as
          soon as there were three rows of them, which is the wrong trade —
          nine postage stamps on one screen read as a wall, not as chats. With
          a fixed row height the FIRST six fill the pane and the rest scroll,
          so each card keeps room for its messages (design §3: 6 per screen). */}
      <div className="grid auto-rows-[360px] grid-cols-3 gap-8">
        {entries.map((entry) => (
          <MiniChatCard key={`${entry.kind}:${entry.id}`} entry={entry} onOpen={onOpen} />
        ))}
      </div>
    </div>
  );
}