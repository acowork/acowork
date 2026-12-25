/**
 * ADR-135 D12 U3 / D25 N3: the one read-only child transcript view.
 *
 * Both delegation edges open the same component: a parent transcript's bubble
 * names a child session and this draws it. Reuses the same ConversationEntry →
 * ChatMessage → foldMessages → MessageBubble / ExploreBlock pipeline as the
 * parent exec session. No composer, no approval write path (U3/U4).
 *
 * Two ways to name the child: the capsule strip's active capsule (the execute
 * surface, store-driven) or an explicit `target` (a caller that already holds
 * the child session id, e.g. a chat-side delegation bubble).
 */

import { useEffect, useMemo, useRef, useState } from "react";
import {
  fetchAgentSessionMessages,
  fetchSubagentMessages,
  useSubagentCapsuleStore,
  NO_CAPSULES_BY_PARENT,
  type SubagentCapsule,
} from "../../stores/subagentCapsuleStore";
import { useChatStore, convertConversationEntry } from "../../stores/chatStore";
import { useAgentStore } from "../../stores/agentStore";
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

type Props = {
  agentId: string;
  /** Explicit child session — overrides the capsule strip's active capsule. */
  target?: { name: string; sessionId: string };
  /**
   * ADR-135 §9.10 R2 #7, the second hop: the bot's own (execute) session.
   * A chat surface's delegation bubble opens it — read-only, like the first.
   */
  agentSession?: string;
  /**
   * ADR-135 §9.10 R2 #7, the first hop: land on the row a citation named.
   * The row is the session's own index (the coordinate the reader pages by).
   */
  citeSeq?: number;
  /** An explicit caller-owned view closes through the caller's own navigation. */
  onClose?: () => void;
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
  childSessionId,
}: {
  block: MessageBlock;
  blockIndex: number;
  blocks: readonly MessageBlock[];
  agentId: string;
  agentName: string;
  childSessionId: string;
}) {
  const agent = useAgentStore((s) => s.agents[agentId]?.meta);

  if (block.type === "explore_group" || block.type === "explore_stub") {
    return (
      <div className={CHAT_INDENT_CSS}>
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

  const showAvatar = shouldShowAgentAvatar(blocks, blockIndex);

  return (
    <div className="flex gap-2">
      {showAvatar ? (
        <div className={AVATAR_CSS}>
          <AgentAvatar
            agentId={agentId}
            displayName={agentName}
            avatarUrl={agent?.avatar ?? null}
            builtinAvatarId={agent?.builtin_avatar}
            version={agent?.version}
            size={28}
          />
        </div>
      ) : message.type === "user" || message.type === "assistant" ? (
        <div className="w-7 shrink-0" />
      ) : null}
      <div className={`min-w-0 flex-1 ${CHAT_INDENT_CSS}`}>
        <MessageBubble
          message={message}
          currentSessionId={childSessionId}
          speakerKind="agent"
          senderAgentId={agentId}
          senderAgentVersion={agent?.version ?? null}
          liveUserName={agentName}
        />
      </div>
    </div>
  );
}

export function ChildSessionView({ agentId, target, agentSession, citeSeq, onClose }: Props) {
  const { t } = useTranslation();
  const parentSessionId = useChatStore((s) => s.agentStates[agentId]?.activeSessionId ?? null);
  const activeKey = useSubagentCapsuleStore((s) => s.agents[agentId]?.activeKey ?? null);
  const byParent = useSubagentCapsuleStore(
    (s) => s.agents[agentId]?.byParent ?? NO_CAPSULES_BY_PARENT,
  );
  const setActive = useSubagentCapsuleStore((s) => s.setActive);
  const closeAgentSession = useSubagentCapsuleStore((s) => s.closeAgentSession);
  const agentName = useAgentStore((s) => s.agents[agentId]?.meta?.name) ?? "subagent";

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

  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** The session index the fetched window starts at — what turns a citation's
   *  session coordinate into a position in `messages`. */
  const [windowStart, setWindowStart] = useState(0);

  useEffect(() => {
    if (!capsule) {
      setMessages([]);
      setError(null);
      return;
    }
    let cancelled = false;
    setLoading(true);
    setError(null);
    void (async () => {
      const page = capsule.name
        ? await fetchSubagentMessages(agentId, capsule.name, capsule.childSessionId)
        : await fetchAgentSessionMessages(agentId, capsule.childSessionId);
      if (cancelled) return;
      setLoading(false);
      if (!page) {
        setError("hostReclaimed");
        setMessages([]);
        return;
      }
      setMessages(
        entriesToMessages(page.messages as ConversationEntry[], agentId),
      );
      setWindowStart(Math.max(0, (page.total ?? page.messages.length) - page.messages.length));
    })();
    return () => {
      cancelled = true;
    };
  }, [agentId, capsule?.name, capsule?.childSessionId]);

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
      className="flex h-full flex-col overflow-hidden bg-surface"
      data-testid="subagent-readonly-view"
    >
      <div className="flex items-center gap-2 border-b border-border px-4 py-2">
        <span className="text-sm font-medium text-fg">
          {capsule.name ? `subagent:${capsule.name}` : t("subagent.agentSession")}
        </span>
        <span className="rounded bg-surface-muted px-1.5 py-0.5 text-10 uppercase text-fg-quiet">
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
              agentSession ? closeAgentSession(agentId) : setActive(agentId, null)
            }
          >
            {t("subagent.backToParent")}
          </button>
        ) : null}
      </div>
      <OverlayScrollbar
        fill="flex"
        containerClassName="min-h-0 flex-1"
        className="px-4 py-3 space-y-3"
      >
        {loading && <p className="text-sm text-fg-quiet">{t("subagent.loading")}</p>}
        {error && (
          <div className="rounded border border-border bg-surface-muted p-3 text-sm text-fg-quiet">
            <p>{t(`subagent.${error}`)}</p>
            {capsule.summary ? (
              <pre className="mt-2 whitespace-pre-wrap text-fg">{capsule.summary}</pre>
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
                childSessionId={capsule.childSessionId}
              />
            </div>
          ))}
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
  if (!parentSessionId || !activeKey) return false;
  return activeKey.startsWith(`${parentSessionId}::`);
}

/**
 * ADR-135 §9.10 R2 #7, the second hop: the execute session a chat surface's
 * delegation bubble opened. Null = the parent transcript is what shows.
 */
export function useSubagentAgentSession(agentId: string): string | null {
  return useSubagentCapsuleStore((s) => s.agents[agentId]?.agentSessionId ?? null);
}
