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
import { OverlayScrollbar } from "../../common/OverlayScrollbar";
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
    // The grid scrolls with the app's own scrollbar, not the OS one: an OS bar
    // on the widest surface in the app reads as a browser, not as a workspace.
    <div
      data-testid="chat-workspace-grid"
      className="flex min-h-0 flex-1 flex-col"
      style={{
        // The same dotted field the workflow canvas wears
        // (`WorkflowCanvas.tsx`): one dot grid for the app's two big
        // backgrounds, so they read as one system. Painted on the field
        // (behind the cards), not on the scroller, so the dots do not swim
        // with the content.
        backgroundImage:
          "radial-gradient(circle at 1px 1px, color-mix(in srgb, var(--color-text) 7%, transparent) 1px, transparent 0)",
        backgroundSize: "20px 20px",
      }}
    >
      <OverlayScrollbar fill="flex" className="px-8 py-4">
        {/* A row is 396px, never a share of the pane: `1fr` shrank every card as
          soon as there were three rows of them, which is the wrong trade —
          nine postage stamps on one screen read as a wall, not as chats. With
          a fixed row height the FIRST six fill the pane and the rest scroll,
          so each card keeps room for its messages (design §3: 6 per screen). */}
        <div className="grid auto-rows-[396px] grid-cols-3 gap-8">
          {entries.map((entry) => (
            <MiniChatCard key={`${entry.kind}:${entry.id}`} entry={entry} onOpen={onOpen} />
          ))}
        </div>
      </OverlayScrollbar>
    </div>
  );
}