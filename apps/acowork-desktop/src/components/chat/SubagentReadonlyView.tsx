/**
 * ADR-135 D12 U3: read-only child transcript.
 *
 * Reuses the same ConversationEntry → ChatMessage → foldMessages →
 * MessageBubble / ExploreBlock pipeline as the parent exec session.
 * No composer, no approval write path (U3/U4).
 */

import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  fetchSubagentExploreDetail,
  fetchSubagentMessages,
  parseCapsuleKey,
  useSubagentCapsuleStore,
  type SubagentCapsule,
  type SubagentExploreDetailState,
} from "../../stores/subagentCapsuleStore";
import { useChatStore, convertConversationEntry } from "../../stores/chatStore";
import { useAgentStore } from "../../stores/agentStore";
import type { ChatMessage, ConversationEntry, ExploreStubMeta } from "../../lib/types";
import { foldMessages, type MessageBlock } from "./messageFolder";
import { MessageBubble } from "./MessageBubble";
import { ExploreBlock } from "./ExploreBlock";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import { VirtualRowList } from "../common/VirtualRowList";
import { useTranslation } from "../../i18n/useTranslation";
import { UserWithAttachmentsBubble } from "./UserWithAttachmentsBubble";
import { CHAT_INDENT_CSS } from "./blockLayout";
import { AgentAvatar } from "../common/AgentAvatar";
import { AVATAR_CSS } from "../../lib/ui-styles";
import { shouldShowAgentAvatar } from "./avatarAnchor";
import { sameValue } from "../../lib/identityPatch";

type Props = {
  agentId: string;
};

/** Row gap — matches the `space-y-3` this list used as a plain `.map`. */
const ROW_GAP_PX = 12;

/**
 * Stable fallback for the capsule selector. A fresh `{}`/`[]` inside a zustand
 * selector is a new snapshot on every check, so useSyncExternalStore re-renders
 * forever ("Maximum update depth exceeded") whenever the agent has no capsules
 * yet — the normal state on a cold start.
 */
const EMPTY_BY_PARENT: Record<string, SubagentCapsule[]> = {};

function entriesToMessages(
  entries: ConversationEntry[],
  agentId: string,
): ChatMessage[] {
  return entries
    .map((e) => convertConversationEntry(e, agentId))
    .filter((m): m is ChatMessage => m !== null);
}

/**
 * One readonly transcript row. `React.memo` + primitive props (plus `block`):
 * a 1.5 s live poll whose page did not change repaints nothing, because the
 * identity-preserving `setMessages` keeps `messages` → `blocks` → `block`
 * identities. A poll that DID append re-folds and hands every row a fresh
 * `block` object, so those rows re-render — but only the ones inside the
 * virtual window, which is what bounds the cost of an append.
 */
const ReadonlyBlock = memo(function ReadonlyBlock({
  block,
  showAvatar,
  agentId,
  agentName,
  childSessionId,
  exploreDetails,
  onFetchExploreDetail,
}: {
  block: MessageBlock;
  showAvatar: boolean;
  agentId: string;
  agentName: string;
  childSessionId: string;
  exploreDetails: Record<string, SubagentExploreDetailState>;
  onFetchExploreDetail: (stubId: string, stub: ExploreStubMeta) => void;
}) {
  const agent = useAgentStore((s) => s.agents[agentId]?.meta);

  // Match VirtualMessageList: avatar is a header ABOVE the turn, not a
  // side column. MessageBubble applies CHAT_INDENT itself; ExploreBlock is
  // wrapped with style marginLeft. The old flex avatar / w-7 spacer path
  // stacked on MessageBubble's indent and left consecutive agent bubbles
  // drifting right of the explore chips.
  const avatarHeader = showAvatar ? (
    <div className="mb-2 mt-1 flex items-center gap-2">
      <AgentAvatar
        agentId={agentId}
        displayName={agentName}
        avatarUrl={agent?.avatar ?? null}
        builtinAvatarId={agent?.builtin_avatar}
        version={agent?.version}
        size={AVATAR_CSS}
        className="shrink-0"
      />
      <div className="flex flex-col">
        <span className="text-xs font-medium text-text-tertiary">{agentName}</span>
        {agent?.role ? (
          <span className="text-10 leading-tight text-text-tertiary">
            {agent.role}
          </span>
        ) : null}
      </div>
    </div>
  ) : null;

  if (block.type === "explore_group" || block.type === "explore_stub") {
    // foldMessages always emits explore_group with `block.stub` / `block.stubId`
    // for groups=stub pages — never type === "explore_stub". Mirror VML.
    const stub = block.stub ?? block.items[0]?.exploreStub;
    const stubId = block.stubId;
    return (
      <>
        {avatarHeader}
        <div style={{ marginLeft: CHAT_INDENT_CSS }}>
          <ExploreBlock
            items={block.items}
            isStreaming={false}
            settled={!block.open}
            currentSessionId={childSessionId}
            stub={stub}
            details={stubId ? exploreDetails[stubId]?.rows : undefined}
            detailError={stubId ? exploreDetails[stubId]?.error : undefined}
            onFetchDetail={
              stubId && stub
                ? () => onFetchExploreDetail(stubId, stub)
                : undefined
            }
          />
        </div>
      </>
    );
  }

  if (block.type === "user_with_parts") {
    const userMessage = block.items[0];
    if (!userMessage) return null;
    return (
      <UserWithAttachmentsBubble
        userMessage={userMessage}
        parts={block.items.slice(1)}
        liveUserName={agentName}
        liveUserAvatarUrl={agent?.avatar}
        liveUserBuiltinAvatarId={agent?.builtin_avatar}
        currentSessionId={childSessionId}
        agentId={agentId}
        speakerKind="agent"
        senderAgentId={agentId}
        senderAgentVersion={agent?.version ?? null}
      />
    );
  }

  const message = block.items[0];
  if (!message) return null;

  return (
    <>
      {avatarHeader}
      <MessageBubble
        message={message}
        currentSessionId={childSessionId}
        speakerKind="agent"
        senderAgentId={agentId}
        senderAgentVersion={agent?.version ?? null}
        liveUserName={agentName}
      />
    </>
  );
});

export function SubagentReadonlyView({ agentId }: Props) {
  const { t } = useTranslation();
  const parentSessionId = useChatStore((s) => s.agentStates[agentId]?.activeSessionId ?? null);
  const activeKey = useSubagentCapsuleStore((s) => s.agents[agentId]?.activeKey ?? null);
  const byParent = useSubagentCapsuleStore(
    (s) => s.agents[agentId]?.byParent ?? EMPTY_BY_PARENT,
  );
  const agentName = useAgentStore((s) => s.agents[agentId]?.meta?.name) ?? "subagent";
  const viewportRef = useRef<HTMLDivElement | null>(null);

  const capsule: SubagentCapsule | null = (() => {
    if (!parentSessionId) return null;
    const parsed = parseCapsuleKey(activeKey);
    if (!parsed || parsed.parentSessionId !== parentSessionId) return null;
    return (
      (byParent[parentSessionId] ?? []).find(
        (c) =>
          c.name === parsed.name &&
          c.childSessionId === parsed.childSessionId,
      ) ?? null
    );
  })();

  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [exploreDetails, setExploreDetails] = useState<
    Record<string, SubagentExploreDetailState>
  >({});

  const live =
    capsule?.liveStatus === "running" ||
    capsule?.liveStatus === "waiting_approval";

  // Reset detail cache when switching child instances.
  useEffect(() => {
    setExploreDetails({});
  }, [capsule?.name, capsule?.childSessionId]);

  // Load once on open; while the child turn is live, keep polling so the
  // readonly view tracks execution the way a normal session does (no MQTT
  // identity on children — HTTP only, ADR-135 D3/D12).
  useEffect(() => {
    if (!capsule) {
      setMessages([]);
      setError(null);
      return;
    }
    let cancelled = false;
    let first = true;
    let sawPage = false;
    const load = async () => {
      if (first) {
        setLoading(true);
        setError(null);
      }
      const page = await fetchSubagentMessages(
        agentId,
        capsule.name,
        capsule.childSessionId,
      );
      if (cancelled) return;
      if (first) {
        setLoading(false);
        first = false;
      }
      if (!page) {
        // First miss → hard fail; later misses keep the last good page.
        if (!sawPage) setError("hostReclaimed");
        return;
      }
      sawPage = true;
      setError(null);
      const next = entriesToMessages(
        page.messages as ConversationEntry[],
        agentId,
      );
      // Identity-preserving write: an unchanged page keeps the array (and so
      // every block/row identity) instead of re-rendering the whole list.
      setMessages((prev) => (sameValue(prev, next) ? prev : next));
    };
    void load();
    if (!live) {
      return () => {
        cancelled = true;
      };
    }
    const timer = window.setInterval(() => {
      void load();
    }, 1500);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [agentId, capsule?.name, capsule?.childSessionId, live]);

  const onFetchExploreDetail = useCallback(
    (stubId: string, stub: ExploreStubMeta) => {
      if (!capsule) return;
      const cached = exploreDetails[stubId];
      if (cached?.rows) return;
      void fetchSubagentExploreDetail(
        agentId,
        capsule.name,
        capsule.childSessionId,
        stubId,
        stub,
      ).then((entries) => {
        if (!entries) {
          setExploreDetails((prev) => ({
            ...prev,
            [stubId]: { error: true },
          }));
          return;
        }
        const rows = entries
          .map((e) => convertConversationEntry(e, agentId))
          .filter((m): m is ChatMessage => m !== null && m.type !== "explore_stub");
        setExploreDetails((prev) => ({
          ...prev,
          [stubId]: { rows },
        }));
      });
    },
    [agentId, capsule, exploreDetails],
  );

  const blocks = useMemo(() => foldMessages(messages), [messages]);
  // Avatar visibility is a per-row boolean derived from the whole block list:
  // passing the list itself as a row prop would re-render every row on each
  // appended tail message.
  const showAvatarFlags = useMemo(
    () => blocks.map((_, i) => shouldShowAgentAvatar(blocks, i)),
    [blocks],
  );

  if (!capsule) return null;

  // No second title row: the capsule bar already names the active specialist.
  // Close / return to parent via the capsule (toggle or ×). Same bg as the
  // parent exec transcript (`bg-chat-body`) — no alternate surface.
  return (
    <div
      className="flex h-full flex-col overflow-hidden bg-chat-body"
      data-testid="subagent-readonly-view"
    >
      <OverlayScrollbar className="px-4 py-3" viewportRef={viewportRef}>
        {loading && <p className="text-sm text-fg-quiet">{t("subagent.loading")}</p>}
        {error && (
          <div className="rounded border border-border/40 bg-chat-body p-3 text-sm text-fg-quiet">
            <p>{t(`subagent.${error}`)}</p>
            {capsule.summary ? (
              <pre className="mt-2 whitespace-pre-wrap text-fg">{capsule.summary}</pre>
            ) : null}
          </div>
        )}
        {!loading && !error && (
          // Windowed + memoized rows (AGENTS.md "chat transcript rendering"):
          // the unchanged poll is free (identities survive) and an append only
          // re-renders the rows the virtual window actually holds.
          <VirtualRowList<MessageBlock>
            items={blocks}
            keyOf={(block) => `${capsule.childSessionId}:${block.blockId}`}
            gap={ROW_GAP_PX}
            scrollContainerRef={viewportRef}
            renderItem={(block, i) => (
              <ReadonlyBlock
                block={block}
                showAvatar={showAvatarFlags[i] ?? false}
                agentId={agentId}
                agentName={agentName}
                childSessionId={capsule.childSessionId}
                exploreDetails={exploreDetails}
                onFetchExploreDetail={onFetchExploreDetail}
              />
            )}
          />
        )}
        {!loading && !error && blocks.length === 0 && (
          <p className="text-sm text-fg-quiet">{t("subagent.noMessages")}</p>
        )}
      </OverlayScrollbar>
      {/* D12 U3: no composer */}
    </div>
  );
}

/** True when ChatPanel should show the read-only child view instead of parent transcript. */
export function useSubagentReadonlyActive(agentId: string): boolean {
  const parentSessionId = useChatStore((s) => s.agentStates[agentId]?.activeSessionId ?? null);
  const activeKey = useSubagentCapsuleStore((s) => s.agents[agentId]?.activeKey ?? null);
  const parsed = parseCapsuleKey(activeKey);
  if (!parentSessionId || !parsed) return false;
  return parsed.parentSessionId === parentSessionId;
}
