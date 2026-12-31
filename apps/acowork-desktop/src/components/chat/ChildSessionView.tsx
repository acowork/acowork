/**
 * ADR-135 D12 U3 / D25 N3: the one read-only child transcript view.
 *
 * Both delegation edges open the same component: a parent transcript's bubble
 * names a child session and this draws it. Reuses the same ConversationEntry →
 * ChatMessage → foldMessages → MessageBubble / ExploreBlock pipeline as the
 * parent exec session. No composer, no approval write path (U3/U4).
 *
 * Chrome / colours: this is the ordinary execution transcript with the write
 * entry ripped out — `bg-chat-body`, initiator-side identity via
 * `useInitiatorIdentity`, agent header with name+role. It must not invent a
 * second palette (`bg-surface` / forced `speakerKind="agent"`).
 *
 * Two ways to name the child: the capsule strip's active capsule (Execute →
 * Worker on the exec surface, store-driven) or an explicit `target` (e.g. the
 * group → chat citation hop). Chat → Execute itself jumps to the primary
 * Session tab — it does not open this view.
 */

import { useCallback, useEffect, useMemo, useRef, useState, type UIEvent } from "react";
import { Loader2 } from "lucide-react";
import {
  fetchAgentSessionMessages,
  fetchSubagentMessages,
  useSubagentCapsuleStore,
  NO_CAPSULES_BY_PARENT,
  type SessionMessagesPage,
  type SubagentCapsule,
} from "../../stores/subagentCapsuleStore";
import { useChatStore, convertConversationEntry } from "../../stores/chatStore";
import { useAgentStore } from "../../stores/agentStore";
import { useUserProfileStore } from "../../stores/userProfileStore";
import { useInitiatorIdentity } from "../../lib/sessionInitiator";
import type { ChatMessage, ConversationEntry } from "../../lib/types";
import { foldMessages, type MessageBlock } from "./messageFolder";
import { MessageBubble } from "./MessageBubble";
import { ExploreBlock } from "./ExploreBlock";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import { useTranslation } from "../../i18n/useTranslation";
import { UserWithAttachmentsBubble } from "./UserWithAttachmentsBubble";
import { CHAT_INDENT_CSS } from "./blockLayout";
import { AgentAvatar } from "../common/AgentAvatar";
import { AVATAR_CSS } from "../../lib/ui-styles";
import { shouldShowAgentAvatar } from "./avatarAnchor";
import type { SpeakerKind } from "./speakerBubble";

/** Same page size the initial open uses (`from_tail&limit=100`). */
const PAGE = 100;
/** Auto-load older when the reader is this close to the top. */
const AUTO_LOAD_TOP_PX = 48;

type Props = {
  agentId: string;
  /** Explicit child session — overrides the capsule strip's active capsule. */
  target?: { name: string; sessionId: string };
  /**
   * Explicit primary-agent session id (Execute → Worker capsule overlay, or
   * a caller that already holds the id). Chat → Execute does not use this.
   */
  agentSession?: string;
  /**
   * ADR-135 §9.10 R2 #7, the first hop: land on the row a citation named.
   * The row is the session's own index (the coordinate the reader pages by).
   */
  citeSeq?: number;
  /** An explicit caller-owned view closes through the caller's own navigation. */
  onClose?: () => void;
  /**
   * When the host already draws `DelegationCapsuleBar` (exec surface), hide
   * this view's own title/close chrome — the capsule row owns that job.
   */
  hideChrome?: boolean;
};

function entriesToMessages(
  entries: ConversationEntry[],
  agentId: string,
): ChatMessage[] {
  return entries
    .map((e) => convertConversationEntry(e, agentId))
    .filter((m): m is ChatMessage => m !== null);
}

function ReadonlyBlock({
  block,
  blockIndex,
  blocks,
  agentId,
  agentName,
  agentRole,
  agentAvatar,
  agentBuiltinAvatar,
  agentVersion,
  childSessionId,
  liveUserName,
  liveUserAvatarUrl,
  liveUserBuiltinAvatarId,
  speakerKind,
  senderAgentId,
  senderAgentVersion,
}: {
  block: MessageBlock;
  blockIndex: number;
  blocks: readonly MessageBlock[];
  agentId: string;
  agentName: string;
  agentRole?: string | null;
  agentAvatar?: string | null;
  agentBuiltinAvatar?: string | null;
  agentVersion?: string | null;
  childSessionId: string;
  liveUserName: string | null | undefined;
  liveUserAvatarUrl: string | null | undefined;
  liveUserBuiltinAvatarId: string | null | undefined;
  speakerKind: SpeakerKind;
  senderAgentId: string | null;
  senderAgentVersion: string | null;
}) {
  // Same column grammar as VirtualMessageList: avatar header ABOVE the first
  // agent block of a turn, then every body row shares one left edge via
  // `CHAT_INDENT_CSS` (a length — never a className).
  const avatarHeader = shouldShowAgentAvatar(blocks, blockIndex) ? (
    <div className="mb-2 mt-1 flex items-center gap-2">
      <AgentAvatar
        agentId={agentId}
        displayName={agentName}
        avatarUrl={agentAvatar ?? null}
        builtinAvatarId={agentBuiltinAvatar}
        version={agentVersion}
        size={AVATAR_CSS}
        className="shrink-0"
      />
      <div className="flex flex-col">
        <span className="text-xs font-medium text-text-tertiary">{agentName}</span>
        {agentRole ? (
          <span className="text-10 leading-tight text-text-tertiary">{agentRole}</span>
        ) : null}
      </div>
    </div>
  ) : null;

  if (block.type === "explore_group" || block.type === "explore_stub") {
    return (
      <>
        {avatarHeader}
        <div style={{ marginLeft: CHAT_INDENT_CSS }}>
          <ExploreBlock
            items={block.items}
            isStreaming={false}
            settled={!block.open}
            currentSessionId={childSessionId}
            stub={
              block.type === "explore_stub"
                ? block.items[0]?.exploreStub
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
        liveUserName={liveUserName}
        liveUserAvatarUrl={liveUserAvatarUrl}
        liveUserBuiltinAvatarId={liveUserBuiltinAvatarId}
        currentSessionId={childSessionId}
        agentId={agentId}
        speakerKind={speakerKind}
        senderAgentId={senderAgentId}
        senderAgentVersion={senderAgentVersion}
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
        liveUserName={liveUserName ?? undefined}
        liveUserAvatarUrl={liveUserAvatarUrl}
        liveUserBuiltinAvatarId={liveUserBuiltinAvatarId}
        speakerKind={speakerKind}
        senderAgentId={senderAgentId}
        senderAgentVersion={senderAgentVersion}
      />
    </>
  );
}

export function ChildSessionView({
  agentId,
  target,
  agentSession,
  citeSeq,
  onClose,
  hideChrome = false,
}: Props) {
  const { t } = useTranslation();
  const parentSessionId = useChatStore((s) => s.agentStates[agentId]?.activeSessionId ?? null);
  const activeKey = useSubagentCapsuleStore((s) => s.agents[agentId]?.activeKey ?? null);
  const byParent = useSubagentCapsuleStore(
    (s) => s.agents[agentId]?.byParent ?? NO_CAPSULES_BY_PARENT,
  );
  const setActive = useSubagentCapsuleStore((s) => s.setActive);
  const closeAgentSession = useSubagentCapsuleStore((s) => s.closeAgentSession);
  const agentMeta = useAgentStore((s) => s.agents[agentId]?.meta);
  const agentName = agentMeta?.name ?? "subagent";

  const capsule: SubagentCapsule | null = (() => {
    if (agentSession) {
      // The execute side: an agent session, not a subagent one. `name` empty is
      // what tells the fetch below which endpoint to read.
      return {
        name: "",
        childSessionId: agentSession,
        summary: "",
        parentSessionId: "",
      };
    }
    if (target) {
      return {
        name: target.name,
        childSessionId: target.sessionId,
        summary: "",
        parentSessionId: parentSessionId ?? "",
      };
    }
    if (!parentSessionId || !activeKey) return null;
    const name = activeKey.slice(parentSessionId.length + 2);
    return (byParent[parentSessionId] ?? []).find((c) => c.name === name) ?? null;
  })();

  // Same initiator wiring as ChatPanel — the own-side bubble skin follows
  // who started THIS child session, not a hard-coded "agent".
  const childSessionId = capsule?.childSessionId ?? null;
  const sessionInitiator = useAgentStore((s) => {
    if (!childSessionId) return null;
    return (
      s.agents[agentId]?.sessions?.find((x) => x.session_id === childSessionId)
        ?.initiator ?? null
    );
  });
  const initiatorIdentity = useInitiatorIdentity(sessionInitiator);
  const profileDisplayName = useUserProfileStore((s) => s.profile.displayName);
  const profileAvatarUrl = useUserProfileStore((s) => s.profile.backendAvatarUrl);
  const profileBuiltinAvatarId = useUserProfileStore(
    (s) => s.profile.backendBuiltinAvatarId,
  );
  const liveUserName = initiatorIdentity?.displayName ?? profileDisplayName;
  const liveUserAvatarUrl = initiatorIdentity
    ? initiatorIdentity.avatarUrl
    : profileAvatarUrl;
  const liveUserBuiltinAvatarId = initiatorIdentity
    ? initiatorIdentity.builtinAvatarId
    : (profileBuiltinAvatarId ?? undefined);
  const speakerKind: SpeakerKind = initiatorIdentity?.kind ?? "user";
  const senderAgentId =
    initiatorIdentity?.kind === "agent" ? sessionInitiator : null;
  const senderAgentVersion =
    initiatorIdentity?.kind === "agent" ? initiatorIdentity.version : null;

  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [loading, setLoading] = useState(false);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** The session index the fetched window starts at — what turns a citation's
   *  session coordinate into a position in `messages`. */
  const [windowStart, setWindowStart] = useState(0);
  const windowStartRef = useRef(0);
  const loadingOlderRef = useRef(false);
  const viewportRef = useRef<HTMLDivElement | null>(null);
  // The capsule object is rebuilt every render; keep a ref so scroll paging
  // does not churn callbacks (and so an in-flight older page still hits the
  // session that was on screen when it started).
  const capsuleRef = useRef(capsule);
  capsuleRef.current = capsule;

  const fetchPage = useCallback(
    async (
      cap: SubagentCapsule,
      opts?: { offset?: number; limit?: number; fromTail?: boolean },
    ): Promise<SessionMessagesPage | null> =>
      cap.name
        ? fetchSubagentMessages(agentId, cap.name, cap.childSessionId, opts)
        : fetchAgentSessionMessages(agentId, cap.childSessionId, opts),
    [agentId],
  );

  useEffect(() => {
    if (!capsule) {
      setMessages([]);
      setError(null);
      setWindowStart(0);
      windowStartRef.current = 0;
      return;
    }
    const opened = capsule;
    let cancelled = false;
    setLoading(true);
    setError(null);
    setLoadingOlder(false);
    loadingOlderRef.current = false;
    void (async () => {
      // Open on the tail first. If a citation lands outside that window,
      // re-fetch a page that contains it so the highlight can settle.
      let page = await fetchPage(opened, { fromTail: true, limit: PAGE });
      if (cancelled) return;
      if (!page) {
        setLoading(false);
        setError("hostReclaimed");
        setMessages([]);
        return;
      }
      let start = Math.max(0, page.total - page.messages.length);
      if (
        citeSeq != null &&
        citeSeq >= 0 &&
        (citeSeq < start || citeSeq >= start + page.messages.length)
      ) {
        const around = Math.max(0, citeSeq - Math.floor(PAGE / 3));
        const cited = await fetchPage(opened, {
          offset: around,
          limit: PAGE,
          fromTail: false,
        });
        if (cancelled) return;
        if (cited) {
          page = cited;
          start = cited.offset;
        }
      }
      if (cancelled) return;
      setLoading(false);
      setMessages(
        entriesToMessages(page.messages as ConversationEntry[], agentId),
      );
      setWindowStart(start);
      windowStartRef.current = start;
    })();
    return () => {
      cancelled = true;
    };
    // citeSeq is intentional: a new citation for the same session re-anchors.
  }, [agentId, capsule?.name, capsule?.childSessionId, citeSeq, fetchPage]);

  const loadOlder = useCallback(async () => {
    const cap = capsuleRef.current;
    if (!cap || loadingOlderRef.current || windowStartRef.current <= 0) {
      return;
    }
    loadingOlderRef.current = true;
    setLoadingOlder(true);
    const el = viewportRef.current;
    const prevHeight = el?.scrollHeight ?? 0;
    const prevTop = el?.scrollTop ?? 0;
    const nextOffset = Math.max(0, windowStartRef.current - PAGE);
    const limit = windowStartRef.current - nextOffset;
    const page = await fetchPage(cap, {
      offset: nextOffset,
      limit,
      fromTail: false,
    });
    loadingOlderRef.current = false;
    setLoadingOlder(false);
    if (!page) return;
    const older = entriesToMessages(
      page.messages as ConversationEntry[],
      agentId,
    );
    setMessages((prev) => [...older, ...prev]);
    setWindowStart(page.offset);
    windowStartRef.current = page.offset;
    // Hold the reader's place: prepend grew scrollHeight, push scrollTop by
    // the same delta (same contract as the 1:1 chat surface).
    requestAnimationFrame(() => {
      if (!el) return;
      el.scrollTop = prevTop + (el.scrollHeight - prevHeight);
    });
  }, [agentId, fetchPage]);

  const hasMoreOlder = windowStart > 0;
  const handleScroll = useCallback(
    (e: UIEvent<HTMLDivElement>) => {
      const el = e.currentTarget;
      if (
        hasMoreOlder &&
        !loadingOlderRef.current &&
        el.scrollTop <= AUTO_LOAD_TOP_PX
      ) {
        void loadOlder();
      }
    },
    [hasMoreOlder, loadOlder],
  );

  const blocks = useMemo(() => foldMessages(messages), [messages]);

  // ADR-135 §9.10 R2 #7: the cited row is a session coordinate, the transcript
  // draws folded blocks — the card is the block the cited message folded into.
  const citeBlockIndex = useMemo(() => {
    if (citeSeq == null || messages.length === 0) return -1;
    const cited = messages[citeSeq - windowStart];
    if (!cited) return -1;
    return blocks.findIndex((b) => b.items.includes(cited));
  }, [citeSeq, windowStart, messages, blocks]);
  const citeRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    if (citeBlockIndex < 0) return;
    citeRef.current?.scrollIntoView({ block: "center" });
  }, [citeBlockIndex, loading]);

  if (!capsule) return null;

  return (
    <div
      className="flex h-full flex-col overflow-hidden bg-chat-body"
      data-testid="subagent-readonly-view"
    >
      {!hideChrome && (
        <div className="flex items-center gap-2 border-b border-border-divider px-4 py-2">
          <span className="text-sm font-medium text-text-secondary">
            {capsule.name ? `subagent:${capsule.name}` : t("subagent.agentSession")}
          </span>
          <span className="rounded bg-chat-bubble px-1.5 py-0.5 text-10 uppercase text-text-tertiary">
            {t("subagent.readOnly")}
          </span>
          {/* A caller-owned overlay closes through the caller's navigation; only
              a capsule the store picked has a store to go back to. An explicit
              target with no `onClose` gets no button — it has no way back. */}
          {onClose ? (
            <button
              type="button"
              className="ml-auto text-xs text-accent hover:underline"
              onClick={onClose}
            >
              {t("common.close")}
            </button>
          ) : !target ? (
            <button
              type="button"
              className="ml-auto text-xs text-accent hover:underline"
              onClick={() =>
                agentSession
                  ? closeAgentSession(agentId, agentSession)
                  : setActive(agentId, null)
              }
            >
              {t("subagent.backToParent")}
            </button>
          ) : null}
        </div>
      )}
      <OverlayScrollbar
        fill="flex"
        containerClassName="min-h-0 flex-1"
        className="px-4 py-3 space-y-3 select-text"
        viewportRef={viewportRef}
        onViewportScroll={handleScroll}
      >
        {hasMoreOlder && (
          <div
            className="py-1 text-center text-10 text-text-tertiary"
            data-testid="subagent-load-older"
          >
            {loadingOlder ? (
              <span className="inline-flex items-center justify-center gap-1.5">
                <Loader2 className="h-3 w-3 animate-spin" />
                {t("chatHistory.loadingEarlier")}
              </span>
            ) : (
              <span>{t("chatHistory.scrollForEarlier")}</span>
            )}
          </div>
        )}
        {loading && <p className="text-sm text-text-tertiary">{t("subagent.loading")}</p>}
        {error && (
          <div className="rounded border border-border-outer bg-chat-bubble p-3 text-sm text-text-tertiary">
            <p>{t(`subagent.${error}`)}</p>
            {capsule.summary ? (
              <pre className="mt-2 whitespace-pre-wrap text-text-secondary">{capsule.summary}</pre>
            ) : null}
          </div>
        )}
        {!loading &&
          !error &&
          blocks.map((block, i) => (
            <div
              key={block.blockId}
              ref={i === citeBlockIndex ? citeRef : undefined}
              data-testid={i === citeBlockIndex ? "subagent-cited-row" : undefined}
              className={
                i === citeBlockIndex
                  ? "-mx-2 rounded-md bg-[var(--color-accent)]/10 px-2"
                  : undefined
              }
            >
              <ReadonlyBlock
                block={block}
                blockIndex={i}
                blocks={blocks}
                agentId={agentId}
                agentName={agentName}
                agentRole={agentMeta?.role}
                agentAvatar={agentMeta?.avatar}
                agentBuiltinAvatar={agentMeta?.builtin_avatar}
                agentVersion={agentMeta?.version}
                childSessionId={capsule.childSessionId}
                liveUserName={liveUserName}
                liveUserAvatarUrl={liveUserAvatarUrl}
                liveUserBuiltinAvatarId={liveUserBuiltinAvatarId}
                speakerKind={speakerKind}
                senderAgentId={senderAgentId}
                senderAgentVersion={senderAgentVersion}
              />
            </div>
          ))}
        {!loading && !error && blocks.length === 0 && (
          <p className="text-sm text-text-tertiary">{t("subagent.noMessages")}</p>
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
  if (!parentSessionId || !activeKey) return false;
  return activeKey.startsWith(`${parentSessionId}::`);
}

/**
 * ADR-135 §9.10 R2 #7, the second hop: the execute session a chat surface's
 * delegation bubble opened. Null = the parent transcript is what shows.
 */
export function useSubagentAgentSession(agentId: string): string | null {
  return useSubagentCapsuleStore(
    (s) => s.agents[agentId]?.activeAgentSessionId ?? null,
  );
}
