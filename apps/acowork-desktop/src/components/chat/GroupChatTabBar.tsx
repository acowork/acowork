// The group chat's tab strip — `SessionTabBar`'s geometry, a different tab model.
//
// Same band, same `TabItem` underline, same `ScrollableTabBar`: the strip wears
// `TAB_STRIP_CN` (the same constant `SessionTabBar` wears) so the two chat
// surfaces cannot drift into two styles.
//
// What differs is what a tab IS. A 1:1 page's tabs are that one agent's
// `openSessionIds` with `activeSessionId` picking the front — one slot per
// agent. A group's tabs are (agentId, sessionId) pairs, and the SAME bot can
// hold several execution sessions in one group, so the pair is stored
// explicitly (`chatSessionStore.groupTabs`) and the strip never has to guess.
//
// The pinned tab is the group conversation itself (never closable) — the same
// coexistence rule as the 1:1 page's pinned Chat tab: opening or closing every
// exec tab always leaves a way back.
import { useTranslation } from "../../i18n/useTranslation";
import { useAgentStore } from "../../stores/agentStore";
import { useChatStore } from "../../stores/chatStore";
import { isProcessing } from "../../lib/types";
import { needsAttention } from "../../lib/sessionAttention";
import { cn } from "../../lib/utils";
import { X } from "lucide-react";
import { OutlineChatIcon, FilledChatIcon } from "../common/ChatIcon";
import { OutlineBrainIcon, FilledBrainIcon } from "../common/BrainIcon";
import { OutlineChatHistoryIcon } from "../common/ChatHistoryIcon";
import { ScrollableTabBar } from "../common/ScrollableTabBar";
import { TabItem, TAB_STRIP_CN } from "../common/tab";
import { Tooltip } from "../common/Tooltip";

/** One open execution session in the group's strip. The pair IS the identity:
 *  two members never share an id, and one bot may appear twice. */
export interface GroupExecTab {
  agentId: string;
  sessionId: string;
}

const tabKey = (t: GroupExecTab) => `${t.agentId}:${t.sessionId}`;

function GroupExecTabItem({
  tab,
  active,
  onSelect,
  onClose,
}: {
  tab: GroupExecTab;
  active: boolean;
  onSelect: () => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  // Live per-session overlay first (fed by the config mapper), the
  // `fetchSessions` snapshot second — the same order `SessionTabBar.getTitle`
  // reads them.
  const liveTitle = useChatStore(
    (s) => s.agentStates[tab.agentId]?.sessionStates[tab.sessionId]?.title,
  );
  const snapshotTitle = useAgentStore(
    (s) => s.agents[tab.agentId]?.sessions.find((x) => x.session_id === tab.sessionId)?.title,
  );
  const botName = useAgentStore((s) => s.agents[tab.agentId]?.meta?.name ?? "");
  const status = useChatStore(
    (s) => s.agentStates[tab.agentId]?.sessionStates[tab.sessionId]?.sessionStatus,
  );
  const isProc = isProcessing(status);
  // "Parked on a card a human must answer" — the sidebar row's rule. Only on
  // tabs that are NOT in front: the front tab's card is already on screen.
  const attention = !active && needsAttention(status);
  const title = liveTitle || snapshotTitle || t("sessionTabBar.untitled");

  return (
    <TabItem
      data-group-session-id={tab.sessionId}
      data-group-agent-id={tab.agentId}
      onClick={onSelect}
      active={active}
    >
      {/* Brain icons: the four states `SessionTabBar` draws, verbatim (accent
          filled when in front, breathing while it works). */}
      {active ? (
        <FilledBrainIcon
          className={cn("h-3.5 w-3.5 shrink-0 text-[var(--color-accent)]", isProc && "animate-pulse")}
        />
      ) : isProc ? (
        <FilledBrainIcon className="h-3.5 w-3.5 shrink-0 animate-pulse text-text-secondary " />
      ) : (
        <OutlineBrainIcon className="h-3.5 w-3.5 shrink-0 text-text-tertiary " />
      )}
      {attention && (
        <span
          data-testid="group-tab-attention-dot"
          className="h-1.5 w-1.5 shrink-0 rounded-full bg-danger-solid"
          title={t("sessionTabBar.attention")}
          aria-label={t("sessionTabBar.attention")}
        />
      )}
      {/* The bot's name is load-bearing here: a group strip mixes members, and
          "Untitled" alone would be three identical tabs. */}
      <span
        title={`${botName} · ${title}`}
        className="min-w-0 flex-1 truncate text-[length:var(--tab-font-size)] leading-[var(--tab-line-height)]"
      >
        {botName ? `${botName} · ${title}` : title}
      </span>
      <Tooltip content={t("sessionTabBar.closeTab")} variant="plain">
        <button
          onClick={(e) => {
            e.stopPropagation();
            onClose();
          }}
          aria-label={t("sessionTabBar.closeTab")}
          className={cn(
            "shrink-0 rounded p-0.5 transition-opacity",
            active
              ? "opacity-60 hover:opacity-100 hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
              : "opacity-0 group-hover:opacity-60 hover:!opacity-100 hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
          )}
        >
          <X className="h-3 w-3" />
        </button>
      </Tooltip>
    </TabItem>
  );
}

export function GroupChatTabBar({
  /** Label of the pinned tab — "群聊", the group conversation itself. */
  groupLabel,
  tabs,
  active,
  onSelectGroup,
  onSelect,
  onClose,
  onOpenChatHistory,
}: {
  groupLabel: string;
  tabs: GroupExecTab[];
  active: GroupExecTab | null;
  onSelectGroup: () => void;
  onSelect: (tab: GroupExecTab) => void;
  onClose: (tab: GroupExecTab) => void;
  onOpenChatHistory?: () => void;
}) {
  const { t } = useTranslation();
  const activeExecId = active ? active.sessionId : undefined;

  return (
    <div className={TAB_STRIP_CN}>
      <ScrollableTabBar
        activeItemSelector={
          activeExecId ? `[data-group-session-id="${activeExecId}"]` : '[data-group-tab="pinned"]'
        }
        activeItemId={activeExecId ?? "pinned"}
      >
        {/* Pinned group tab: the conversation the member tabs hang off. Never
            closable — closing every exec tab must land somewhere. */}
        <TabItem data-group-tab="pinned" onClick={onSelectGroup} active={active === null}>
          {active === null ? (
            <FilledChatIcon className="h-3.5 w-3.5 shrink-0 text-[var(--color-accent)]" />
          ) : (
            <OutlineChatIcon className="h-3.5 w-3.5 shrink-0 text-text-tertiary " />
          )}
          <span
            className={cn(
              "min-w-0 flex-1 truncate text-[length:var(--tab-font-size)] leading-[var(--tab-line-height)]",
              active === null && "text-text-secondary ",
            )}
          >
            {groupLabel}
          </span>
        </TabItem>
        {tabs.map((tab) => (
          <GroupExecTabItem
            key={tabKey(tab)}
            tab={tab}
            active={active !== null && tabKey(active) === tabKey(tab)}
            onSelect={() => onSelect(tab)}
            onClose={() => onClose(tab)}
          />
        ))}
      </ScrollableTabBar>

      {/* The strip's own trailing cluster stays a flex row of 24px tiles, so a
          surface that has something to put there reads like its 1:1 sibling. */}
      <div className="flex items-center gap-1 pr-2 shrink-0">
        {/* Group history (ADR-097) — the same tile, in the same place and under
            the same rule as `SessionTabBar`: only while the pinned tab is in
            front, because the entry targets THAT transcript. */}
        {active === null && onOpenChatHistory && (
          <div className="relative inline-flex">
            <Tooltip content={t("chatHistory.title")} variant="plain">
              <button
                onClick={onOpenChatHistory}
                aria-label={t("chatHistory.title")}
                className="inline-flex items-center justify-center rounded h-6 w-6 text-text-tertiary hover:bg-[var(--color-accent)]/10 hover:text-text-tertiary dark:hover:bg-[var(--color-accent)]/15 transition-colors"
              >
                <OutlineChatHistoryIcon size={14} />
              </button>
            </Tooltip>
          </div>
        )}
      </div>
    </div>
  );
}
