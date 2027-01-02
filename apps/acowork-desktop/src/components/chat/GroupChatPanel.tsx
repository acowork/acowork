/**
 * GroupChatPanel — the middle-pane surface for a project group chat
 * (design 27 §4.4 / §5.3). Mounted by AppLayout when
 * `useProjectGroupStore.activeGroupId` is set.
 *
 * It is deliberately a thin twin of `AgentChatView`: same rows, same
 * bubble visuals, same execution blocks — but multi-party. The message
 * window lives in `chatSessionStore.windows[sessionId]` (the doorbell
 * keeps it fresh); this component only renders and sends.
 *
 * Send channels (§5.3, ADR-106 D6/D7):
 * - plain text  -> `/api/intents/mentions` with no targets: the Gateway
 *   archives the row (no bot is addressed; ADR-137 auto-route retired);
 * - `@Agent`    -> the same entry with `targets` (one row + one turn each).
 *   That is the whole mention gesture: ADR-135 D27 retired the second level
 *   (naming one of the agent's execution sessions) — `target_sessions` /
 *   `force_new_for` are left to the card-answer path only;
 * - reply to a block -> `/api/intents/chat-message` with `in_reply_to`, which
 *   the Gateway resolves into that round's agent and session (level 1);
 * - right-click an own unanswered archive-only bubble ->
 *   `POST /api/intents/address` (patch `meta.mentions` + deliver, same id).
 * A card is answered inside its block, against the execution session (D8) —
 * it is not a chat row and never travels through this composer.
 *
 * `ponytail:` ceilings vs the 1:1 surface — no model/workspace seed
 * toolbar (group turns are seeded by the mentioned agent's defaults),
 * no scroll-anchored pagination (a "load earlier" button instead). The
 * composer matches the 1:1 chat surface's attachment abilities: `+` menu
 * attach + Ctrl+V paste into the session's `files/` dir, ids forwarded on
 * the mention/archive send. Upgrade path: fold in the seed chips once the
 * mentions channel carries `session_config`.
 */

import {
  useCallback,
  useEffect,
  useMemo,
  memo,
  useRef,
  useState,
  type UIEvent,
  type MouseEvent as ReactMouseEvent,
} from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import {
  Send,
  Loader2,
  ChevronDown,
  ChevronsDown,
  ArrowRight,
  MessageSquare,
  Quote,
} from "lucide-react";
import { startScreenshot } from "../../lib/screenshot";
import { useTranslation } from "../../i18n/useTranslation";
import type { Components } from "react-markdown";
import { formatBubbleTime } from "../../lib/formatTime";
import { BubbleMetaActions } from "./BubbleMetaActions";
import { ComposerPlusMenu } from "./ComposerPlusMenu";
import { contentBottomGap } from "../../lib/transcriptBottomSpace";
import { cn } from "../../lib/utils";
import { CAPSULE_PANE_CN } from "../common/capsule";
import { COMPOSER_FIELD_ONE_LINE_PX, useAutoGrowTextarea } from "../../hooks/useAutoGrowTextarea";
import { useComposerAutofocus } from "../../hooks/useComposerAutofocus";
import { useChatComposerBridge } from "../../hooks/useChatComposerBridge";
import { usePersistedChatComposerDraft } from "../../hooks/usePersistedChatComposerDraft";
import { COMPOSER_SHELL_CN, COMPOSER_WRAP_CN, composerChip, composerPlusButton, composerSendButton, listRowSelected, toolbarIconButton } from "../../lib/ui-styles";
import { getGatewayUrl } from "../../lib/config";
import { fetchDirectory } from "../../lib/auth-api";
import type { DirectoryUser } from "../../lib/types";
import { useStickToBottom } from "../../lib/stickToBottom";
import { Tooltip } from "../common/Tooltip";
import { AgentAvatar } from "../common/AgentAvatar";
import { AVATAR_CSS } from "../../lib/ui-styles";
import { UserAvatar } from "../common/UserAvatar";
import { OverlayScrollbar, OverlayScrollTarget } from "../common/OverlayScrollbar";
import { ScrollEdgeShadow, SCROLL_EDGE_SHADOW_THRESHOLD_PX } from "../common/ScrollEdgeShadow";
import { OVERLAY_SCROLL_HOST_CLASS, OVERLAY_SCROLL_VIEWPORT_CLASS } from "../common/overlayScrollThumb";
import { ChatAttachmentChip } from "./ChatAttachmentChip";
import { UploadingFileChips, useUploadingFiles } from "./uploadProgress";
import { ChatUsageIcon } from "./ChatUsageIcon";
import { openChatAttachment } from "../../lib/openChatAttachment";
import { ExecAttachmentLabels } from "./ExecAttachmentLabels";
import { bubbleMetaAnchor } from "./bubbleMetaAnchor";
import { bubbleShapeClass } from "./bubbleShape";
import { ChatNoticeEventRow } from "./ChatNoticeEventRow";
import { DeliveryAlertLine } from "./DeliveryAlertLine";
import {
  answerWithChoice,
  groupCardAddress,
  isCardNotice,
  type CardAnswerHandler,
  type CardChoice,
} from "../../lib/chatCardAnswer";
import { ChatTurnStatusLine } from "./ChatTurnStatusLine";
import { agentActivity, liveActivityStatus } from "../../lib/agentActivity";
import { rememberChatHostSessionId } from "../../lib/chatHostSession";
import { useChatHostSessionMap } from "../../hooks/useChatHostSessionId";
import { ChatTurnHeader, type TurnIdentity } from "./ChatTurnHeader";
import { turnInflight, resolveExpectedResponders } from "../../lib/chatTurnInflight";
import { ChatRunBubble } from "./ChatRunBubble";
import {
  ChatExecuteEventGroupView,
  groupEventsByRow,
  useChatExecuteEvents,
  type ChatExecuteEventGroup,
} from "./ChatExecuteEvents";
import { ChildSessionView } from "./ChildSessionView";
import { SessionCapsuleStrip } from "./SessionCapsuleStrip";
import { cardAnswerFor, activeAsk, activeRoundCard, type TranscriptItem } from "../../lib/chatTranscript";
import type { ChatBlockEntry } from "../../lib/chatBlocks";
import { ChatAskDock, RoundCardDock } from "./ChatAskDock";
import { useRevealPendingAsk } from "./useRevealPendingAsk";
import { useTranscriptLayout } from "./useTranscriptLayout";
import { useChatConversation } from "../../hooks/useChatConversation";
import { detectPaste } from "./pasteDetect";
import { ChatMarkdown } from "./ChatMarkdown";
import { CollapsibleChatContent } from "./CollapsibleChatContent";
import { isPmDispatchChatRow } from "./pmDispatch";
import {
  VirtualRowList,
  type VirtualRowListHandle,
} from "../common/VirtualRowList";
import { TranscriptBottomSpace } from "./TranscriptBottomSpace";
import { TRANSCRIPT_VIEWPORT_ANCHOR_CLASS } from "./transcriptViewportClass";
import { useAuthStore } from "../../stores/authStore";
import { useAgentStore } from "../../stores/agentStore";
import { useUserProfileStore } from "../../stores/userProfileStore";
import { useProjectGroupStore } from "../../stores/projectGroupStore";
import {
  fetchCardAnswer,
  useChatSessionStore,
  type ChatMessageRow,
  type GroupExecTab,
} from "../../stores/chatSessionStore";
import { useChatStore } from "../../stores/chatStore";
import { useAgentInboxStore } from "../../stores/agentInboxStore";
import { GroupChatTabBar } from "./GroupChatTabBar";
import { ChatPanel } from "./ChatPanel";
import { DelegationCapsuleBar } from "./DelegationCapsuleBar";
import { ChatPaneScopeProvider } from "../../lib/chatPaneScope";
import { useChatBlockStore } from "../../stores/chatBlockStore";
import { showToast } from "../common/ToastProvider";
import { ChatHistoryDialog } from "./ChatHistoryDialog";
import { useLocateMessage } from "../../lib/useLocateMessage";
import {
  ContextMenu,
  useContextMenu,
  type ContextMenuItem,
} from "../common/ContextMenu";

/** One pinned group → chat Source capsule (ADR-135 §9.10 R2 #7). */
type ChatSourceCap = {
  agentId: string;
  sessionId: string;
  seq: number;
  label: string;
};

function chatSourceKey(c: Pick<ChatSourceCap, "agentId" | "sessionId">): string {
  return `${c.agentId}::${c.sessionId}`;
}

// Stable empty tab list so the strip keeps its children identity while the
// group has no member tabs open (AGENTS.md store rule: no fresh array per
// render).
const NO_GROUP_TABS: GroupExecTab[] = [];

// Same markdown shell as AgentChatView's bubbles (kept local on purpose:
// extracting a shared component would touch two surfaces for one class
// list — do that when a third chat surface appears).
/**
 * Group-surface block typography only. The behavioural overrides (fenced code,
 * links, table scroll) and the `prose` shell now live in `ChatMarkdown`, shared
 * with the 1:1 chat and the execution bubbles — see the drift note there.
 *
 * Two group behaviours were intentionally dropped when the copies merged, both
 * toward the house style rather than away from it: fenced code is dedented like
 * every other surface, and links take `.prose a` (globals.css) instead of a
 * hard-coded `text-[var(--color-accent)] underline`.
 */
const chatBlockComponents: Components = {
  p: ({ children }: { children?: React.ReactNode }) => (
    <p className="mb-2 text-sm leading-relaxed last:mb-0">{children}</p>
  ),
  code: ({ children }: { children?: React.ReactNode }) => (
    <code className="rounded bg-black/10 px-1 py-0.5 text-xs dark:bg-white/10">
      {children}
    </code>
  ),
  ul: ({ children }: { children?: React.ReactNode }) => (
    <ul className="mb-2 list-disc pl-5">{children}</ul>
  ),
  ol: ({ children }: { children?: React.ReactNode }) => (
    <ol className="mb-2 list-decimal pl-5">{children}</ol>
  ),
  li: ({ children }: { children?: React.ReactNode }) => (
    <li className="text-sm leading-relaxed">{children}</li>
  ),
};

// ── Participant naming ────────────────────────────────────────────────

/** Resolve a participant id to a display name + kind. Agents come from
 *  the local agent registry; humans from the account directory (fetched
 *  once per panel mount — it is small and bounded). Unknown id (agent on
 *  another machine, removed account) falls back to a short id. */
function useParticipantNamer(directory: DirectoryUser[]) {
  const agentsMap = useAgentStore((s) => s.agents);
  // The logged-in account is deliberately absent from `list_directory` (the
  // contact picker excludes the caller), so resolve "me" from the live profile
  // or every message addressed to me paints its raw uuid.
  const me = useAuthStore((s) => s.account?.user_id ?? "");
  const profile = useUserProfileStore((s) => s.profile);
  const dirById = useMemo(() => {
    const m = new Map<string, DirectoryUser>();
    for (const u of directory) m.set(u.user_id, u);
    return m;
  }, [directory]);
  // Name **and** avatar come from the same lookup: the account directory for
  // people, the agent registry for agents. Resolving the name but leaving the
  // avatar blank used to fall back to `userProfileStore` — i.e. the logged-in
  // account's icon on every other participant's bubble (t-9764c5fa).
  return useCallback(
    (id: string): ParticipantWho => {
      const agent = agentsMap[id]?.meta;
      if (agent) {
        return {
          name: agent.name || id,
          isAgent: true,
          avatarUrl: agent.avatar ?? null,
          builtinAvatarId: agent.builtin_avatar ?? null,
        };
      }
      if (me && id === me) {
        return {
          name: profile.displayName || id.slice(0, 8),
          isAgent: false,
          avatarUrl: profile.backendAvatarUrl ?? null,
          builtinAvatarId: profile.backendBuiltinAvatarId ?? null,
        };
      }
      const user = dirById.get(id);
      if (user)
        return {
          name: user.display_name || user.username,
          isAgent: false,
          avatarUrl: user.avatar ?? null,
          builtinAvatarId: user.builtin_avatar ?? null,
        };
      return {
        name: id.slice(0, 8),
        isAgent: false,
        avatarUrl: null,
        builtinAvatarId: null,
      };
    },
    [agentsMap, dirById, me, profile],
  );
}

/** What a participant id resolves to on this surface. */
interface ParticipantWho {
  name: string;
  isAgent: boolean;
  avatarUrl: string | null;
  builtinAvatarId: string | null;
}

// ── Row renderer ──────────────────────────────────────────────────────

/** What the composer is currently addressed to (ADR-106 D6 level 1): one
 *  round's reference row. `id` is sent as `in_reply_to`, which the Gateway
 *  resolves into the round's agent and execution session — so "continue that
 *  run" never reaches a model as a guess. `quote` is the one-line reminder
 *  shown above the input. */
interface ReplyTarget {
  id: string;
  quote: string;
}

interface RowProps {
  row: ChatMessageRow;
  me: string;
  /** Chat session the row belongs to — attachment thumbnails are addressed
   *  through it (the `files/` dir is session-scoped, §4.2.1), and the
   *  execution block's read is participation-checked against it (ADR-106 D10). */
  chatSessionId: string;
  nameOf: (id: string) => ParticipantWho;
  /** Admin viewing a group they never joined: runs are shown, never
   *  answered — posting into someone else's project stays forbidden. */
  readOnly?: boolean;
  /** Sender of the message this row answers (`in_reply_to`'s `from`) — the
   *  counterparty of a reply whose own `to` is empty.
   *  Resolved by the parent through its message_id → from index. */
  triggerFrom?: string;
  /** Right-click on a participant's avatar / name → the panel's "@name"
   *  menu. Undefined when the panel has no mention target for that row. */
  onMentionContextMenu?: (e: ReactMouseEvent, id: string) => void;
  /** Right-click on an own unanswered `user_message` → re-address with a live
   *  agent participant (in-place @, no second bubble). */
  onAddressContextMenu?: (e: ReactMouseEvent, row: ChatMessageRow) => void;
  /** Answer an addressing card (ADR-106 D6 levels 3 and 5) by re-delivering the
   *  utterance it asks about, now addressed. Undefined for a read-only viewer
   *  (D10): deciding where someone else's words go is not a bystander's call. */
  onChooseCard?: CardAnswerHandler;
  /** ADR-106 revision 2026-11-04: click a reference source chip (or the `@`
   *  picker's "去续投") to locate that run's block in the transcript. A
   *  navigation, not an address — it never changes what a message carries. */
  onLocateRef?: (sessionId: string) => void;
  /** ADR-135 §9.10 R2 #7 (citation is the entry point): open the chat session
   *  row a group answer was written from, read-only, landed on that row. */
  onOpenCitation?: (agentId: string, sessionId: string, seq: number) => void;
  /** ADR-138: the collaboration topic this row belongs to, derived from the
   *  transcript (`meta.panel_root`). Absent on a row that is in no topic. */
  panel?: PanelRowInfo;
}

/**
 * ADR-138 D2: what a row says about its collaboration topic — read off the
 * transcript alone, never off a store or a table (a topic IS its rows).
 *
 * The host is the first name the human's opening row woke (`mentions[0]`,
 * ADR-138 D1), and the round count is the host's own rows in the topic so far:
 * display only, and there is no cap to reach (D7) — the count is a fact, not a
 * budget. `host` is `null` while the root row is outside the loaded window,
 * which is why the round is `0` there: an unknown host is not guessed.
 */
export interface PanelRowInfo {
  root: string;
  host: string | null;
  /** 1-based, host rows only; 0 on any other row. */
  round: number;
  /** ADR-138 D9: human-facing short code; `0` = legacy / unknown. */
  topicNo: number;
}

/** Capsule label: `topic · N`, falling back to a root prefix on legacy rows. */
function topicCapsuleLabel(root: string, topicNo: number): string {
  return topicNo > 0 ? `topic · ${topicNo}` : `topic · ${root.slice(0, 4)}`;
}

/** One pass over the loaded window, two reads: which bot hosts each topic, then
 *  how many host rows each topic has had.
 *
 *  `prev` is the previous pass: an unchanged triple is **carried over by
 *  identity**, so a new row does not re-render every topic row of the transcript
 *  (the memoized row takes this as a prop — render-perf plan L1 / AGENTS.md
 *  "stable prop identities"). Without it the map is rebuilt fresh per commit and
 *  `React.memo` never holds for a topic row. */
function panelRowInfo(
  items: TranscriptItem[],
  keyOf: (item: TranscriptItem) => string,
  prev: Map<string, PanelRowInfo>,
): Map<string, PanelRowInfo> {
  const hosts = new Map<string, string | null>();
  const topicNos = new Map<string, number>();
  const out = new Map<string, PanelRowInfo>();
  const rounds = new Map<string, number>();
  for (const it of items) {
    if (it.kind !== "row") continue;
    const meta = it.row.meta;
    const root = meta?.panel_root;
    if (!root) continue;
    if (meta?.message_id === root) hosts.set(root, meta.mentions?.[0] ?? null);
    else if (!hosts.has(root)) hosts.set(root, null);
    const no = typeof meta?.topic_no === "number" && meta.topic_no > 0 ? meta.topic_no : 0;
    if (no > 0) topicNos.set(root, no);
    else if (!topicNos.has(root)) topicNos.set(root, 0);
    const host = hosts.get(root) ?? null;
    const topicNo = topicNos.get(root) ?? 0;
    const seen = rounds.get(root) ?? 0;
    const isHostRow = host !== null && it.row.from === host;
    if (isHostRow) rounds.set(root, seen + 1);
    const key = keyOf(it);
    const next: PanelRowInfo = {
      root,
      host,
      round: isHostRow ? seen + 1 : 0,
      topicNo,
    };
    const old = prev.get(key);
    out.set(
      key,
      old &&
        old.root === next.root &&
        old.host === next.host &&
        old.round === next.round &&
        old.topicNo === next.topicNo
        ? old
        : next,
    );
  }
  return out;
}

/**
 * The recipients a message is addressed to, resolved from the durable row's
 * own coordinates — the "who is this for" the group surface otherwise leaves
 * to guesswork. A `user_message` names its target in `to`, except an @-fan-out
 * broadcast which leaves `to` empty and lists the woken agents in
 * `meta.mentions`; an `agent_message` names the initiator it answers in `to`.
 * Empty when the row carries no address (a human-to-human row, an old
 * broadcast) — then no chip is painted. The whole capsule is a display
 * affordance; the transient-execution-session binding lives in the data, the
 * chip just shows it.
 *
 * `mentions` is read BEFORE `to` (plan §8 #1, §0-6): a collaboration-topic row
 * names everybody it addressed in `mentions` and the same row also carries `to`
 * (the human the host answers), so a `to`-first order would paint one capsule
 * and throw the roster away.
 */
function rowToTargets(
  row: ChatMessageRow,
  triggerFrom?: string,
): string[] {
  const mentions = row.meta?.mentions;
  if (mentions && mentions.length > 0) return mentions;
  if (row.to) return [row.to];
  if (row.kind === "user_message") return [];
  // An execution-session echo row answers one specific message: its
  // counterparty is that trigger's sender, resolved from `in_reply_to`
  // (`to` is empty on this write path — the address lives on the row it
  // answers).
  if (triggerFrom) return [triggerFrom];
  return [];
}

/**
 * A "who is this addressed to" pill — the counterparty of the execution
 * session this message was bound to. Rendered uniformly on both user and
 * agent messages so the group reads as one exchange per row, not a wall of
 * unattributed bubbles. The display name comes from the row's caller (the
 * same `nameOf` the avatar uses); an unknown id falls back to its short form.
 */
function ToChip({ name, role }: { name: string; role?: string }) {
  const { t } = useTranslation();
  return (
    <span
      className={cn(
        "inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-10 font-medium",
        "border-border-outer bg-[var(--color-accent)]/10 text-text-secondary",
      )}
    >
      <span className="font-semibold">{t("groupChat.toChip")}</span>
      <ArrowRight className="h-3 w-3 shrink-0" aria-hidden />
      <span className="max-w-[14rem] truncate">{name}</span>
      {/* ADR-138 D1: with several bots named only the first is answered — a
          rule the sender must be able to SEE, so each capsule says which role
          that name was given. */}
      {role && (
        <span className="shrink-0 font-normal text-text-tertiary">{role}</span>
      )}
    </span>
  );
}

/**
 * A collaboration-topic pill (ADR-138): which topic, which round, whether the
 * row is its conclusion. The `TO` capsule says who a message reached; this says
 * where in a multi-bot exchange it stands — a different question, so a
 * different pill, and quiet enough to sit beside the capsule.
 */
function PanelChip({ label, title }: { label: string; title?: string }) {
  return (
    <span
      title={title}
      className={cn(
        "inline-flex items-center rounded-full border px-2 py-0.5 text-10 font-medium",
        "border-border-outer bg-panel-inset text-text-tertiary",
      )}
    >
      {label}
    </span>
  );
}

/**
 * One transcript row. Memoized for the same reason as AgentChatView's RowView:
 * the composer re-renders this host on every keystroke, and the host re-runs
 * `rows.map` — without memo that re-parses every markdown body in the window
 * (chat-transcript render-perf plan L1). Every prop is reference-stable while
 * the window is unchanged: `nameOf` is a `useCallback` and the handlers are
 * host-level callbacks.
 */
const GroupRowView = memo(function GroupRowView({
  row,
  me,
  chatSessionId,
  nameOf,
  triggerFrom,
  onMentionContextMenu,
  onAddressContextMenu,
  onChooseCard,
  onLocateRef,
  onOpenCitation,
  panel,
}: RowProps) {
  const { t } = useTranslation();
  const profile = useUserProfileStore((s) => s.profile);
  const agentsMap = useAgentStore((s) => s.agents);

  if (row.kind === "execution_round") {
    // A reference row that names no round (a missing coordinate) addresses
    // nothing, so it has no run to fold into and keeps its own explicit hole
    // (ADR-106 D3). Every row that DOES name a round is drawn by the session's
    // `ChatRunBubble` and reaches it as a `run` item — not as a row.
    return (
      <ChatTurnStatusLine
        className="px-4"
        text={t("chatView.block.notFound")}
      />
    );
  }

  if (row.kind === "system_notice") {
    // A notice is a fact about the channel, not an utterance; the addressing
    // card is the agent's own question and stands here as its own line.
    // Whether the viewer may ANSWER was decided once, for every item shape, by
    // `cardAnswerFor` at the render site (D10 — only the person the card asked).
    // This branch only binds the row the answer belongs to, and states that the
    // card stands here as its own line — so it owns the identity above it.
    const choose =
      isCardNotice(row.meta?.notice_type) && onChooseCard
        ? (choice: CardChoice) => onChooseCard(row, choice)
        : undefined;
    return (
      <ChatNoticeEventRow
        row={row}
        className="px-4"
        identity="own"
        onChoose={choose}
        authorName={nameOf(row.from).name}
      />
    );
  }

  const own = row.kind === "user_message" && row.from === me;
  // The PM's dispatch speaks in the task creator's name, but its words are the
  // PM's: the task title and description, written as Markdown by the PM
  // service. `meta.task_id` is the dispatch's own marker (the human send path
  // never sets it), so this is the one `user_message` that is not something a
  // person typed.
  const pmDispatch = isPmDispatchChatRow(row);
  const who: ParticipantWho = own
    ? { name: profile.displayName, isAgent: false, avatarUrl: null, builtinAvatarId: null }
    : nameOf(row.from);
  // Right-click on a participant's avatar / name → the panel's "@name" menu.
  // Everyone but me: @-ing an agent wakes it, @-ing a person is a plain
  // mention — but the picker lists both (§5.3.1), so the menu must too.
  const openMentionMenu =
    row.from !== me
      ? (e: ReactMouseEvent) => onMentionContextMenu?.(e, row.from)
      : undefined;
  const agentMeta = who.isAgent ? agentsMap[row.from]?.meta : undefined;
  // Who this row is addressed to (see `rowToTargets`). Resolved outside the
  // kind branches so the hook order stays unconditional; empty means the row
  // carries no address and no chip is painted.
  const toTargets = rowToTargets(row, triggerFrom);
  // ADR-138: the topic's own labels. All read off the derived `panel` and
  // `meta`, all display-only — the switch, the title and the round are the
  // Gateway's facts, this surface only draws them.
  const hostName = panel?.host ? nameOf(panel.host).name : null;
  const hostRow = !!panel && panel.round > 0;

  // Avatar is a 40px side column (left for others, right for own) — the same
  // primitive the user↔user inbox (`MessageRow`) and user↔agent thread
  // (`AgentChatView`) use, so all three chat surfaces read as one layout:
  // name above the bubble, bubble beside the avatar, timestamp below the
  // bubble revealed on hover.
  const avatar = who.isAgent ? (
    <span onContextMenu={openMentionMenu} className="shrink-0">
      <AgentAvatar
        agentId={row.from}
        displayName={who.name}
        avatarUrl={agentMeta?.avatar}
        version={agentMeta?.version}
        builtinAvatarId={agentMeta?.builtin_avatar ?? null}
        size={AVATAR_CSS}
        className="mt-1 shrink-0"
      />
    </span>
  ) : own ? (
    <UserAvatar
      displayName={profile.displayName}
      avatarUrl={profile.backendAvatarUrl ?? null}
      builtinAvatarId={profile.backendBuiltinAvatarId ?? undefined}
      size={AVATAR_CSS}
      className="mt-1 shrink-0"
    />
  ) : (
    <span onContextMenu={openMentionMenu} className="shrink-0">
      <UserAvatar
        displayName={who.name}
        avatarUrl={who.avatarUrl}
        builtinAvatarId={who.builtinAvatarId}
        size={AVATAR_CSS}
        className="mt-1 shrink-0"
      />
    </span>
  );

  return (
    <div
      className={cn(
        "mb-2 flex items-start gap-2 px-4",
        own ? "justify-end" : "justify-start",
      )}
    >
      {!own && avatar}
      <div
        className={cn(
          "flex min-w-0 flex-1 flex-col",
          own ? "items-end" : "items-start",
        )}
      >
        {who.name && (
          <div className="mt-[2px] flex flex-col">
            <span className="flex items-center gap-1">
              <span
                className="text-xs text-text-tertiary"
                onContextMenu={openMentionMenu}
              >
                {who.name}
              </span>
              {/* ADR-138 D1: the bot the topic's opening row named first hosts
                  it — a participant's reply is a different voice, so it is said
                  out loud rather than left to the reader to infer. */}
              {hostRow && (
                <span
                  data-testid="panel-host-badge"
                  className="rounded-full bg-[var(--color-accent)]/15 px-1 text-10 font-semibold leading-[14px] text-accent"
                >
                  {t("groupChat.panelHost")}
                </span>
              )}
            </span>
            {/* Agent role line — mirrors the user↔agent thread
                (`AgentChatView`), which pairs the name with the agent's
                role so a group reader can tell which specialist spoke. */}
            {who.isAgent && agentMeta?.role && (
              <span className="text-10 leading-tight text-text-tertiary">
                {agentMeta.role}
              </span>
            )}
          </div>
        )}
        <div
          className={cn(
            "group mt-[6px] flex max-w-[var(--content-max-width)] flex-col",
            // Same rule as the 1:1 thread: the meta block hugs the bubble's own
            // outer edge (see `bubbleMetaAnchor`). This surface already did it;
            // it now reads from the one home of the rule so the two chat
            // surfaces cannot drift apart again.
            bubbleMetaAnchor(own ? "own" : "peer"),
          )}
        >
          {/* Header chips: who the message is addressed to. One TO capsule per
              target — an @-fan-out row wakes several agents and shows them all.
              The run's own coordinates (task id, drill-down) belong to the
              execution block now (ADR-106 D3/D13), not to the utterance. */}
          {(toTargets.length > 0 || panel) && (
            <div
              className={cn(
                "mb-1 flex flex-wrap items-center gap-1.5",
                own ? "justify-end" : "justify-start",
              )}
            >
              {/* ADR-138 D2: which topic this row is on, so interleaved topics
                  stay readable. It names the host, which is what a reader knows
                  the topic by — the host is its host for the whole topic. */}
              {panel && (
                <PanelChip
                  label={topicCapsuleLabel(panel.root, panel.topicNo)}
                  title={
                    hostName
                      ? t("groupChat.panelTopic", { name: hostName })
                      : t("groupChat.panelTopicBare")
                  }
                />
              )}
              {/* The host's own rows count the rounds. Display only: there is no
                  cap to run into (ADR-138 D7). */}
              {hostRow && (
                <PanelChip label={t("groupChat.panelRound", { round: panel?.round ?? 0 })} />
              )}
              {row.meta?.panel_close && (
                <PanelChip label={t("groupChat.panelConclusion")} />
              )}
              {toTargets.map((id, i) => (
                <ToChip
                  key={id}
                  name={nameOf(id).name}
                  role={
                    // Only a roster the row itself named has roles: the human's
                    // opening / closing row (first name hosts) and the host's
                    // own row (every name is a participant it asked). A capsule
                    // resolved from `to` addresses a person, not a role.
                    !panel || (row.meta?.mentions?.length ?? 0) === 0
                      ? undefined
                      : row.kind === "user_message" && i === 0
                        ? t("groupChat.panelHost")
                        : t("groupChat.panelParticipant")
                  }
                />
              ))}
            </div>
          )}
          {/* ADR-135 §9.10 R2 #7: an answer the chat agent wrote names the chat
              transcript row it came from. Clicking it opens that transcript
              read-only, landed on the row. Owner-only entry (§9.8 #29): the
              transcript is the bot's own (D22), so an ordinary group member is
              not offered the way in — `undefined` is local mode, still shown. */}
          {/* Same pill grammar as `ToChip` / `PanelChip` — not a bare
              underline link. Opens the bot's chat transcript that produced
              this group answer (ADR-135 §9.10 R2 #7). */}
          {row.meta?.chat_session_id &&
            typeof row.meta.chat_seq === "number" &&
            onOpenCitation &&
            agentsMap[row.from]?.meta.can_manage !== false && (
              <button
                type="button"
                data-testid="chat-source-chip"
                className={cn(
                  "mb-1 inline-flex items-center gap-1 self-start rounded-full border px-2 py-0.5 text-10 font-medium transition-colors",
                  "border-border-outer bg-panel-inset text-text-tertiary",
                  "hover:border-accent/40 hover:bg-[var(--color-accent)]/10 hover:text-accent",
                )}
                onClick={() =>
                  onOpenCitation(
                    row.from,
                    row.meta!.chat_session_id!,
                    row.meta!.chat_seq!,
                  )
                }
              >
                <MessageSquare className="h-3 w-3 shrink-0" aria-hidden />
                {t("groupChat.sourceChip")}
              </button>
            )}
          {/* Attachment chips above the bubble, on the speaker's side — same
              grammar as the 1:1 chat surface. An attachments-only message
              paints chips alone and the empty-bubble placeholder is suppressed
              so the row does not collapse to a blank bubble. */}
          {row.attachments && row.attachments.length > 0 && (
            <div
              className={cn(
                "mb-1 flex flex-wrap gap-1.5",
                own ? "justify-end" : "justify-start",
              )}
            >
              {row.attachments.map((a) => (
                <ChatAttachmentChip
                  key={a.id}
                  chatSessionId={chatSessionId}
                  attachment={a}
                  onClick={() => void openChatAttachment(chatSessionId, a)}
                />
              ))}
            </div>
          )}
          {/* ADR-100 D12: a PM task session is bound to this group's chat, so a
              turn composed in its execution view arrives here as a `user_message`
              whose attached items are labels. They also count as content, which
              is what keeps a file-with-no-words head row from painting the
              empty-turn placeholder. A workspace arm is openable (D12 Rev.
              2026-11) and resolves against the workspaces of the participant
              who pointed at it — which is this row's sender when the sender is
              an Agent. A human's own row stays decorative here: this surface is
              not bound to one Agent's workspace registry, so there would be
              nothing honest to resolve against. */}
          <ExecAttachmentLabels
            labels={row.meta?.exec_attachments}
            align={own ? "end" : "start"}
            agentId={who.isAgent ? row.from : null}
          />
          {/* The group column is an `items-start` flex column, so the bubble is
             shrink-to-fit too: without the clamp, content that cannot be
             squeezed (a mermaid SVG's natural width, an unwrapped table, one
             long token) widened the bubble past the row's `max-w-[var(
             --content-max-width)]` and spilled under the next panel. The clamp
             hands that overflow to the inner scroll containers. */}
          {(row.body ||
            !(
              row.attachments?.length || row.meta?.exec_attachments?.length
            )) && (
            <div
              onContextMenu={
                own &&
                row.kind === "user_message" &&
                !row.delivery?.answered &&
                !pmDispatch &&
                onAddressContextMenu
                  ? (e) => onAddressContextMenu(e, row)
                  : undefined
              }
              className={cn(
                "max-w-full px-[11px] py-[7px] leading-relaxed break-words select-text",
                own ? bubbleShapeClass("own") : bubbleShapeClass("peer"),
                own
                  ? pmDispatch
                    // Markdown wears the NEUTRAL bubble: the prose palette is
                    // painted for that backdrop, and the accent one is what the
                    // human typed. A dispatch's Markdown in the accent bubble
                    // paints near-black on a blue field — the "user bubble text
                    // turned black" defect, one level up. The side (right, own
                    // avatar) still says "this is mine".
                    ? "bg-chat-bubble text-text-primary"
                    : "bg-chat-user text-chat-user-text"
                  : "bg-chat-bubble text-text-primary",
              )}
            >
              {/* Human input is literal text, markdown is agent speech — the
                same renderer split the user↔agent thread (`AgentChatView`)
                and the execution surface (`UserWithAttachmentsBubble`) apply
                to their user rows. Routing `user_message` through
                ChatMarkdown here was the drift: the prose shell paints
                `color: var(--tw-prose-body)` (a page-level near-black) on
                its own wrapper, which beats the white `text-chat-user-text`
                the accent-filled own-bubble inherits — the "user bubble text
                turned black" defect. It also made `**bold**` render bold in
                a group chat while reading as literal text in the 1:1 chat.
                The PM's dispatch is the one exception: nobody typed its
                words, they are generated Markdown, and they belong to the
                PM — so they render as speech (see `pmDispatch.ts`). */}
              {row.body ? (
                row.kind === "user_message" && !pmDispatch ? (
                  <div className="whitespace-pre-wrap break-words">
                    {row.body}
                  </div>
                ) : (
                  /* Agent speech is folded: an agent's answer is usually
                    LONG — a PM's task message to a group is the common case
                    — and an unclamped bubble under every row turns the
                    transcript into a wall of text, so paging through the
                    conversation means scrolling past one. The fold shows the
                    first ten lines and a chevron that opens the rest. */
                  <CollapsibleChatContent text={row.body}>
                    <ChatMarkdown
                      content={row.body}
                      components={chatBlockComponents}
                    />
                  </CollapsibleChatContent>
                )
              ) : (
                <span className="text-xs text-text-tertiary italic">
                  {t("groupChat.emptyTurn")}
                </span>
              )}
            </div>
          )}
          {/* ADR-106 revision 2026-11-04: the `@session` material attached to
              this utterance, read off the row's pinned `meta.refs` (no new
              read). Source chips on the speaker's side under the bubble — one
              click jumps to that run's block. */}
          {row.meta?.refs && row.meta.refs.length > 0 && (
            <div
              className={cn(
                "mb-0.5 mt-1 flex flex-wrap gap-1",
                own ? "justify-end self-end" : "justify-start self-start",
              )}
            >
              {row.meta.refs.map((r) => (
                <button
                  key={`${r.agent_instance_id}|${r.session_id}|${r.round_id}`}
                  type="button"
                  onClick={() => onLocateRef?.(r.session_id)}
                  className="inline-flex max-w-[12rem] items-center gap-1 rounded bg-chat-bubble px-1.5 py-0.5 text-10 text-text-tertiary hover:text-text-secondary"
                  title={r.session_id}
                >
                  <Quote className="h-3 w-3 shrink-0" />
                  <span className="truncate">{r.session_id}</span>
                </button>
              ))}
            </div>
          )}
          {/* A send that failed, while it is still news (ADR-105 D5 rev.
              2026-11-06). It rides on the human's row, not the transcript, and
              it expires on its own — the yellow receipt used to be a row that
              nothing ever removed. `alert.target` names the agent, so a group
              says which member the message never reached. */}
          {row.delivery?.alert ? (
            <DeliveryAlertLine
              alert={row.delivery.alert}
              name={nameOf(row.delivery.alert.target).name}
              align={own ? "end" : "start"}
              className="mt-0.5"
            />
          ) : null}
          <div className="mt-1 flex items-center gap-1.5">
            {/* Copy only, and only on a human's utterance — the same reason
                the 1:1 thread has no resend here: a group row is a chat-log
                entry, not a turn in an agent session. */}
            {row.kind === "user_message" && <BubbleMetaActions copyText={row.body} />}
            <span className="text-10 text-text-tertiary opacity-0 transition-opacity group-hover:opacity-100">
              {formatBubbleTime(row.ts * 1000)}
            </span>
          </div>
        </div>
      </div>
      {own && avatar}
    </div>
  );
});

interface GroupItemProps extends Omit<RowProps, "row"> {
  item: TranscriptItem;
  /** Every round's block read — what a run's delegation bubble names. */
  entries: Record<string, ChatBlockEntry | undefined>;
  /** Open a run's child transcript read-only (ADR-135 §9.10 R1 #5). */
  onOpenExec: (agentId: string, execSessionId: string, label?: string) => void;
  /** The delegations this item's row opened (`groupEventsByRow`). */
  delegations?: ChatExecuteEventGroup[];
}

/**
 * One item of the folded transcript: an execution session's block, or a row.
 *
 * This is where the session-level fold (ADR-106's presentation contract) becomes
 * a component on the group surface; `GroupRowView` stays the per-row renderer it
 * always was. The memo boundary sits on the item the list keys on, so a composer
 * keystroke re-paints nothing (render-perf plan L1) — the same reason `RowView`
 * is memoized.
 *
 * A run is drawn as the delegation it is (ADR-135 D25): one bubble naming the
 * child session, state word + latest answer, and a click that opens that
 * session read-only. Its pending decision is docked on THIS surface
 * (`RoundCardDock`), never inside the bubble.
 */
const GroupItemView = memo(function GroupItemView({
  item,
  entries,
  onOpenExec,
  delegations,
  ...rowProps
}: GroupItemProps) {
  if (item.kind === "run") {
    // Same horizontal inset as GroupRowView — keep left/right avatar gutters
    // symmetric with the human side of the transcript.
    return (
      <div className="px-4 py-1">
        <ChatRunBubble block={item} entries={entries} onOpen={onOpenExec} />
      </div>
    );
  }
  return (
    <>
      <GroupRowView {...rowProps} row={item.row} />
      {delegations?.map((group) => (
        <ChatExecuteEventGroupView
          key={group.key}
          group={group}
          onOpen={onOpenExec}
        />
      ))}
    </>
  );
});

// ── Mention resolution ────────────────────────────────────────────────

/** Resolve `@<agent name>` tokens against the session's agent
 *  participants (the client resolves mentions — the Gateway never parses
 *  free text, §5.3). A name inside another word still counts (wechat-style,
 *  cheap and predictable).
 *
 *  The result is in **text order**, not participant order: the first target
 *  is the topic's host (group_panel `derive` reads `mentions[0]`), so the
 *  order the human typed the `@`s is the one the group has to see. */
export function resolveMentions(
  text: string,
  agents: Array<{ id: string; name: string }>,
): string[] {
  const hits = new Map<string, number>();
  for (const a of agents) {
    if (!a.name || hits.has(a.id)) continue;
    const at = text.indexOf(`@${a.name}`);
    if (at >= 0) hits.set(a.id, at);
  }
  return [...hits.entries()].sort((a, b) => a[1] - b[1]).map(([id]) => id);
}

/** Active `@`-mention token under the caret, for the autocomplete picker.
 *  `start` is the index of the `@`; `query` is the (whitespace-free) text
 *  typed after it. The caret must sit inside the token, and the `@` must not
 *  sit inside a latin word (`a@b` stays a plain email) — a `@` after CJK or
 *  punctuation opens the picker, which is how Chinese is typed.
 *  Mirrors `resolveMentions`' `@Name` matching — a picked entry always
 *  fans out. Returns `null` when the caret is not in a mention token. */
export function detectMention(
  value: string,
  caret: number,
): { query: string; start: number } | null {
  const before = value.slice(0, caret);
  const at = before.lastIndexOf("@");
  if (at < 0) return null;
  const token = before.slice(at + 1);
  // Whitespace ends the query — "@foo bar" closes the picker.
  if (/\s/.test(token)) return null;
  // The `@` must not sit inside a latin word (`a@b` stays a plain email).
  // A `@` after CJK / punctuation opens the picker — that is how Chinese is typed.
  if (at > 0 && /[A-Za-z0-9_]/.test(before[at - 1]!)) return null;
  return { query: token, start: at };
}

/** Case-insensitive substring filter on the display name (wechat-style: a
 *  name inside another word still matches — same rule as resolveMentions).
 *  Generic so the caller's extra fields (e.g. `isAgent`, used to pick the
 *  row avatar) survive the filter. */
export function filterMentionCandidates<T extends { id: string; name: string }>(
  candidates: T[],
  query: string,
): T[] {
  const q = query.toLowerCase();
  if (!q) return candidates;
  return candidates.filter((c) => c.name.toLowerCase().includes(q));
}

/** Splice `@name ` over the active mention token and report the new caret
 *  position (just past the inserted text and one trailing space). */
export function applyMention(
  value: string,
  caret: number,
  mentionStart: number,
  name: string,
): { value: string; caret: number } {
  const inserted = `@${name} `;
  const next = value.slice(0, mentionStart) + inserted + value.slice(caret);
  return { value: next, caret: mentionStart + inserted.length };
}

// ── View ──────────────────────────────────────────────────────────────

export function GroupChatPanel({
  /** Collapse to the multi-chat grid (design §6). Absent where there is no grid
   *  (mobile, tests) — the toolbar then looks exactly as it did. */
}: {
} = {}) {
  const { t } = useTranslation();
  const activeGroupId = useProjectGroupStore((s) => s.activeGroupId);
  // The active session may be a project group OR a 1:1 `user_user` DM — both
  // live in the shared `chat_sessions` store and render through this surface.
  const group = useProjectGroupStore(
    (s) =>
      s.groups.find((g) => g.session_id === s.activeGroupId) ??
      s.dms.find((d) => d.session_id === s.activeGroupId) ??
      null,
  );
  const me = useAuthStore((s) => s.account?.user_id ?? "");
  // The group's own tab strip: member execution sessions opened from a
  // capsule, each a (bot, session) pair. `null` active = this conversation.
  // `?.` because a store mock in the white-box tests hands over a partial
  // state (no `groupTabs`) — a group with no tab state is "no member tabs",
  // not a crash.
  const groupTabs = useChatSessionStore((s) =>
    activeGroupId ? s.groupTabs?.[activeGroupId] : undefined,
  );
  const execTab = groupTabs?.active ?? null;
  const win = useChatSessionStore((s) =>
    activeGroupId ? s.windows[activeGroupId] : undefined,
  );
  const sending = useChatSessionStore((s) =>
    activeGroupId ? s.sending[activeGroupId] : false,
  );
  // The turn this device sent here and has not seen an outcome for (ADR-106
  // D9's claim, keyed by the id the send's response carried).
  const inflightTurn = useChatSessionStore((s) =>
    activeGroupId ? s.inflight[activeGroupId] : undefined,
  );
  const pendingLocateSeq = useChatSessionStore((s) =>
    activeGroupId ? (s.windows[activeGroupId]?.pendingLocateSeq ?? null) : null,
  );

  const [historyOpen, setHistoryOpen] = useState(false);
  /**
   * ADR-135 §9.10 R2 #7: group → member chat Source hop.
   * Same capsule strip grammar as `ExecSessionCapsuleBar` (back + closable
   * capsules + horizontal scroll): each Source click pins a capsule; several
   * can stay open; the active one covers the group transcript read-only.
   */
  const [chatSources, setChatSources] = useState<ChatSourceCap[]>([]);
  const [activeChatSourceId, setActiveChatSourceId] = useState<string | null>(
    null,
  );
  // Leaving the group drops the strip — citations are scoped to this surface.
  useEffect(() => {
    setChatSources([]);
    setActiveChatSourceId(null);
  }, [activeGroupId]);
  const openCitation = useCallback(
    (agentId: string, sessionId: string, seq: number) => {
      const label =
        useAgentStore.getState().agents[agentId]?.meta.name?.trim() || "chat";
      const id = chatSourceKey({ agentId, sessionId });
      setChatSources((prev) => {
        const i = prev.findIndex(
          (c) => c.agentId === agentId && c.sessionId === sessionId,
        );
        if (i < 0) {
          return [...prev, { agentId, sessionId, seq, label }];
        }
        const next = prev.slice();
        next[i] = { ...next[i]!, seq, label };
        return next;
      });
      setActiveChatSourceId(id);
    },
    [],
  );
  // Canvas (and any other outside hop) writes `pendingGroupChatSource`; apply
  // it through the SAME openCitation path the Source chip uses — one capsule
  // strip, one ChildSessionView, no second overlay.
  const pendingGroupChatSource = useChatSessionStore(
    (s) => s.pendingGroupChatSource,
  );
  useEffect(() => {
    if (!activeGroupId || !pendingGroupChatSource) return;
    if (pendingGroupChatSource.groupId !== activeGroupId) return;
    openCitation(
      pendingGroupChatSource.agentId,
      pendingGroupChatSource.sessionId,
      pendingGroupChatSource.seq,
    );
    useChatSessionStore.getState().clearPendingGroupChatSource();
  }, [activeGroupId, pendingGroupChatSource, openCitation]);
  const activeChatSource =
    activeChatSourceId == null
      ? null
      : (chatSources.find((c) => chatSourceKey(c) === activeChatSourceId) ??
        null);
  // Inbox visibility: a finish on the open group Chat Source / Exec tab must
  // not mark unread (same contract as 1:1 `setVisibleAgent`). Track the
  // concrete session ids; clear when the capsule/tab goes away.
  useEffect(() => {
    const inbox = useAgentInboxStore.getState();
    if (activeChatSource) {
      inbox.setSessionVisible(
        activeChatSource.agentId,
        activeChatSource.sessionId,
        true,
      );
    }
    return () => {
      if (!activeChatSource) return;
      useAgentInboxStore
        .getState()
        .setSessionVisible(
          activeChatSource.agentId,
          activeChatSource.sessionId,
          false,
        );
    };
  }, [activeChatSource]);
  useEffect(() => {
    if (!execTab) return;
    useAgentInboxStore
      .getState()
      .setSessionVisible(execTab.agentId, execTab.sessionId, true);
    return () => {
      useAgentInboxStore
        .getState()
        .setSessionVisible(execTab.agentId, execTab.sessionId, false);
    };
  }, [execTab]);
  // Chat → Execute opens that member's execution session as a TAB IN THIS
  // GROUP'S STRIP (ADR-135 D12, revised: no more jumping to the bot's page).
  // Nothing here selects the agent — leaving the group surface is exactly what
  // the old drill did and what the tab strip replaces.
  //
  // The cold-load is the panel's job because neither store knows this tab
  // exists: `fetchSessions` first (the tab's title and `can_write`, and it
  // prunes the agent's own strip to the Runtime's Active set — it must not run
  // after the open it would prune), then `openSession` (history window +
  // Runtime activation; it also pins the agent's `activeSessionId` to this
  // session, which is what a send from the tab uses).
  const openExecSession = useCallback(
    (agentId: string, sessionId: string) => {
      if (!activeGroupId) return;
      const groupId = activeGroupId;
      useChatSessionStore.getState().openGroupExecTab(groupId, { agentId, sessionId });
      void useAgentStore.getState().fetchSessions(agentId, 1);
      void useChatStore.getState().openSession(agentId, sessionId);
    },
    [activeGroupId],
  );
  /** Front an already-open member tab: no re-open, no re-fetch. */
  const selectExecTab = useCallback(
    (groupId: string, tab: GroupExecTab) => {
      useChatSessionStore.getState().setGroupActiveTab(groupId, tab);
      // The execution surface reads the agent's active session for its sends.
      useChatStore.getState().setActiveTab(tab.agentId, tab.sessionId);
    },
    [],
  );
  const selectGroupTab = useCallback((groupId: string) => {
    useChatSessionStore.getState().setGroupActiveTab(groupId, null);
  }, []);
  const closeExecTab = useCallback((groupId: string, tab: GroupExecTab) => {
    useChatSessionStore.getState().closeGroupExecTab(groupId, tab);
    // Same two steps the 1:1 strip takes: close it for real, then drop the
    // execution surface's own tab.
    void useAgentStore
      .getState()
      .closeSession(tab.agentId, tab.sessionId)
      .then(() => useChatStore.getState().closeTab(tab.agentId, tab.sessionId))
      .catch(() => {});
  }, []);
  // Scroll viewport, captured alongside `useStickToBottom`'s callback ref so
  // the locate effect can query `[data-seq]` rows within it.
  const containerRef = useRef<HTMLDivElement | null>(null);

  // Text + finished attachment chips survive leaving this group/DM
  // (switch bot / remount) via composerDraftCache.
  const {
    text: draft,
    setText: setDraft,
    attachments: pendingAttachments,
    setAttachments: setPendingAttachments,
    clearDraft: clearComposerDraft,
    parkDraft,
  } = usePersistedChatComposerDraft(activeGroupId);
  // The round the composer is answering, when it is answering one (the chip
  // above the input names it; see `ReplyTarget`).
  const [replyTarget, setReplyTarget] = useState<ReplyTarget | null>(null);
  const [directory, setDirectory] = useState<DirectoryUser[]>([]);
  const nameOf = useParticipantNamer(directory);
  const agentsMap = useAgentStore((s) => s.agents);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  // One line tall until the draft wraps, six lines max — the same field the
  // 1:1 composers use.
  useAutoGrowTextarea(textareaRef, draft);
  // Open / switch group or DM: the pane remounts on groupId, so a mount
  // focus is enough — without it every open needs a mouse click first.
  useComposerAutofocus(textareaRef, activeGroupId);
  // Right-click on an agent's avatar / name → the "@name" menu. One menu for
  // the whole panel: the payload carries the right-clicked participant.
  const mentionMenu = useContextMenu<{ id: string }>();
  const addressMenu = useContextMenu<{ row: ChatMessageRow }>();
  const [uploading, setUploading] = useState(false);
  // In-flight uploads for the tray below. This panel owns both group chats and
  // one-to-one DMs, so a large attachment to another human lands here.
  const { uploadingFiles, begin: beginUpload, cancel: cancelUpload } =
    useUploadingFiles();
  const fileInputRef = useRef<HTMLInputElement>(null);

  // @-mention autocomplete: the active token under the caret + which popup
  // row is highlighted (keyboard nav). `null` = caret is not inside a mention.
  const [mention, setMention] = useState<{
    query: string;
    start: number;
  } | null>(null);
  const [mentionActive, setMentionActive] = useState(0);
  const pickerRef = useRef<HTMLDivElement>(null);

  // Virtualized transcript handle (see the adapters below). Declared before the
  // follow hook: the hook delegates bottom-positioning to the list's
  // convergence anchor, because a single `scrollTop = scrollHeight` write
  // cannot land on a virtualized bottom whose height is still an estimate.
  const listRef = useRef<VirtualRowListHandle | null>(null);
  // Scroll-edge shadow state: same band `ChatPanel` (exec session) draws, so
  // the seam under the tab strip reads identically on every surface.
  const [scrolledFromTop, setScrolledFromTop] = useState(false);

  // Bottom-positioning mechanism for the follow controller — same contract as
  // in AgentChatView; see VirtualRowList.scrollToBottom for the arming.
  const positionAtBottom = useCallback(
    () => listRef.current?.scrollToBottom() ?? false,
    [],
  );

  // Prepend stability is `VirtualRowList`'s `anchorTo: "end"` — do NOT pass
  // `older.length` as a height-delta prependSignal; that conflates growth
  // above the viewport with live bottom growth and re-pins follow to the tail.
  const {
    ref: scrollRef,
    stickNow,
    unpin,
    atBottom,
  } = useStickToBottom(
    [win?.tail.length ?? 0, activeGroupId],
    activeGroupId,
    () => {},
    undefined,
    positionAtBottom,
    // Same rule as the 1:1 surface: a locate owns the viewport until its fade
    // ends, so the follow is never re-pinned into the page it just loaded.
    pendingLocateSeq != null,
  );

  // Merged container capture — a STABLE callback on purpose. An inline arrow is
  // a new identity every render, which makes React detach the ref (`null`) and
  // re-attach the same node: the follow controller would un-bind/re-bind on
  // every keystroke in the composer, and `OverlayScrollbar` would rebuild its
  // own ref setter each time.
  const setViewport = useCallback(
    (el: HTMLDivElement | null) => {
      containerRef.current = el;
      // `useStickToBottom` hands back a callback ref in production, but a
      // plain object ref is a valid React ref too — forward only the former so
      // a merged container capture never calls a non-function.
      if (typeof scrollRef === "function") scrollRef(el);
    },
    [scrollRef],
  );

  // Directory for human sender names — best-effort, once per mount.
  useEffect(() => {
    const token = useAuthStore.getState().accessToken;
    if (!token) return;
    void fetchDirectory(getGatewayUrl(), token)
      .then(setDirectory)
      .catch(() => {});
  }, []);

  // The stream is now a straight durable log: every retired milestone renders
  // as nothing (the shared renderer returns null) and the only state line the
  // surface adds is derived below. No projection layer is needed.
  // The conversation is BOUND by the same middleware the grid card and the 1:1
  // view use: window, fold and block reads are one object, so a group card
  // cannot draw a different conversation than the panel it opens into.
  const { rows, layout, items, entries } = useChatConversation(activeGroupId, null, false);
  // ADR-135 D25 N3: the pending round decision is docked on this surface — the
  // one that owns the write entry — instead of inside a run block.
  const dockedCard = useMemo(() => activeRoundCard(items, entries), [items, entries]);
  const reloadBlocks = useChatBlockStore((s) => s.reload);
  // D9's claim read against this transcript: the send is owed its first visible
  // outcome until a row answers its id. It drives the WAIT LINE only — never the
  // composer. A turn can run for minutes (measured: 2m39s from "Send to X" to the
  // bot's first answer row), and the runtime steers a mid-turn chat message into
  // the running turn (ADR-044 §4.5) instead of aborting it, so a second send has
  // somewhere to go. `sending` (the POST itself, ~150 ms) is the only lock.
  const turnLive = turnInflight(rows, inflightTurn);
  const turnWaiting = sending || turnLive;
  const composerLocked = sending;
  // The turn header's faces (ADR-106 revision 2026-11-08): the claim's
  // expected responders — mention list / replied round's agent / default
  // responder, the delivery decision's own inputs — resolved through the
  // agent registry. ONE unresolved face degrades the WHOLE header to the
  // centered line: a stack with a hole in it guesses louder than a name.
  const turnHeaderIdentities = useMemo<TurnIdentity[]>(() => {
    const ids = inflightTurn?.responders ?? [];
    if (ids.length === 0) return [];
    const out: TurnIdentity[] = [];
    for (const id of ids) {
      const meta = agentsMap[id]?.meta;
      if (!meta) return [];
      out.push({
        id,
        displayName: meta.name || id,
        role: meta.role ?? null,
        avatarUrl: meta.avatar ?? null,
        builtinAvatarId: meta.builtin_avatar ?? null,
      });
    }
    return out;
  }, [inflightTurn, agentsMap]);
  // Release the claim once a row answers it, so the surface stops asserting a
  // turn the transcript has already settled.
  useEffect(() => {
    if (!activeGroupId || !inflightTurn) return;
    if (turnInflight(rows, inflightTurn)) return;
    useChatSessionStore
      .getState()
      .settleTurn(activeGroupId, inflightTurn.messageId);
  }, [rows, inflightTurn, activeGroupId]);
  // Virtualization adapters (render-perf L2): the same keys, estimates and
  // seq→item index the 1:1 view uses, scoped to this group.
  const {
    rowsRef,
    keyOfSeqRef,
    virtualKeyOf,
    virtualEstimate,
    virtualAttrs,
    seqsByItem,
  } = useTranscriptLayout(rows, activeGroupId ?? "", layout);
  // The router's open question, and the run it asks about (ADR-106 revision
  // 2026-11-11): it is docked at the bottom of this surface, and the run stands
  // above it as a bubble so the question still has a subject.
  const askBlock = useMemo(() => activeAsk(items), [items]);
  // What the agent(s) are doing while this send waits (the 1:1 view's rule,
  // same source). Candidates are the newest run block PER responder named by
  // the claim — a member's older, unrelated session is not this turn's work —
  // and `liveActivityStatus` refuses to pick a word when more than one of them
  // is busy, which is exactly the fan-out case design 27 §5.3.1 already
  // refuses to name an agent for.
  const waitRunSessions = useMemo(() => {
    const ids = new Set(turnHeaderIdentities.map((i) => i.id));
    if (ids.size === 0) return [];
    const seen = new Set<string>();
    const out: { instanceId: string; execSessionId: string }[] = [];
    for (let i = items.length - 1; i >= 0; i--) {
      const it = items[i];
      if (it?.kind !== "run" || !ids.has(it.instanceId)) continue;
      if (seen.has(it.instanceId)) continue;
      seen.add(it.instanceId);
      out.push({ instanceId: it.instanceId, execSessionId: it.execSessionId });
    }
    return out;
  }, [items, turnHeaderIdentities]);
  // Citation → chat-host UUID per bot (ADR-135 §9.10 R2 #7). Newest wins
  // per agent; used by the wait line and the group usage list.
  const citedHostByAgent = useMemo(() => {
    const out: Record<string, string> = {};
    if (!activeGroupId) return out;
    for (let i = rows.length - 1; i >= 0; i--) {
      const r = rows[i];
      const sid = r?.meta?.chat_session_id;
      if (
        typeof sid === "string" &&
        sid.trim() &&
        r?.from &&
        !out[r.from]
      ) {
        out[r.from] = sid.trim();
        rememberChatHostSessionId(r.from, activeGroupId, sid.trim());
      }
    }
    return out;
  }, [rows, activeGroupId]);
  // Same resolve + fetchSessionState path as ChatUsageIcon / 1:1 chat.
  // Poll while the turn is live — first @ may mint the host mid-turn.
  const hostRosterIds = turnHeaderIdentities.map((i) => i.id);
  const hostByResponder = useChatHostSessionMap(
    hostRosterIds,
    activeGroupId ?? undefined,
    citedHostByAgent,
    { pollWhileMissing: turnWaiting },
  );
  // Prefer chat-host status (the bot calling tools on this surface) over a
  // delegated execute run. Both layers go through `liveActivityStatus` so a
  // group fan-out with two busy responders still refuses to name one bot's
  // tool (design 27 §5.3.1) — `preferLiveActivity` would pick the first.
  // Citation for this group wins over the resolved map (stale-safe on switch).
  const waitRunStatus = useChatStore((s) => {
    const chatStatuses = turnHeaderIdentities.map((i) => {
      const host = citedHostByAgent[i.id] ?? hostByResponder[i.id];
      return host
        ? (s.agentStates?.[i.id]?.sessionStates?.[host]?.sessionStatus ?? null)
        : null;
    });
    const execStatuses = waitRunSessions.map(
      (c) =>
        s.agentStates?.[c.instanceId]?.sessionStates?.[c.execSessionId]
          ?.sessionStatus ?? null,
    );
    return (
      liveActivityStatus(chatStatuses) ?? liveActivityStatus(execStatuses)
    );
  });
  const waitActivity = agentActivity(waitRunStatus, t);
  // Host sessions that may have chat→execute intent_send receipts — one host
  // per responder, so this is a list, not a single id (the 1:1 panel's case).
  // Citation last: same preference as `waitRunStatus` above — a fresh citation
  // must win over a stale resolved host on group switch / citation update.
  const chatExecuteHosts = useMemo(
    () =>
      Object.entries({ ...hostByResponder, ...citedHostByAgent })
        .filter(([, sid]) => !!sid.trim())
        .map(([agentId, hostSessionId]) => ({ agentId, hostSessionId })),
    [citedHostByAgent, hostByResponder],
  );
  const execEvents = useChatExecuteEvents(chatExecuteHosts);
  const anchoredEvents = useMemo(
    () => groupEventsByRow(items, execEvents),
    [items, execEvents],
  );
  // ADR-138 D2: the collaboration topics, derived from the loaded window and
  // nothing else — a topic is its rows. Pure rendering: the row order, the
  // windowing and the memo boundary all stay exactly as they were, which is
  // what the carried-over identities below are for.
  const prevPanels = useRef(new Map<string, PanelRowInfo>());
  const panelsByItem = useMemo(
    () => panelRowInfo(items, virtualKeyOf, prevPanels.current),
    [items, virtualKeyOf],
  );
  prevPanels.current = panelsByItem;
  // ADR-138 D3: the topics this human opened and that have not concluded yet.
  // They are the only ones this human may close, so this is the whole audience
  // of the close control — the Gateway refuses anybody else anyway.
  const myOpenTopics = useMemo(() => {
    const open = new Map<
      string,
      { root: string; host: string | null; topicNo: number; requested: boolean }
    >();
    for (const it of items) {
      if (it.kind !== "row") continue;
      const meta = it.row.meta;
      const root = meta?.panel_root;
      if (!root) continue;
      const topicNo =
        typeof meta?.topic_no === "number" && meta.topic_no > 0 ? meta.topic_no : 0;
      if (meta?.message_id === root && it.row.from === me) {
        open.set(root, {
          root,
          host: meta.mentions?.[0] ?? null,
          topicNo,
          requested: false,
        });
        continue;
      }
      const topic = open.get(root);
      if (!topic) continue;
      if (topicNo > 0 && topic.topicNo === 0) topic.topicNo = topicNo;
      // A conclusion is the HOST's `panel_close` row — the initiator's own close
      // request carries the flag too, and it is not an answer.
      if (meta?.panel_close && topic.host && it.row.from === topic.host) {
        open.delete(root);
      } else if (meta?.panel_close && it.row.from === me) {
        // The request is already in the transcript: the host is answering it,
        // so the control has nothing left to ask for.
        topic.requested = true;
      }
    }
    return [...open.values()];
  }, [items, me]);
  // A question the router asks about a run is drawn at that run's block, which
  // stays where the exchange began — this is what brings the reader there.
  // Declared AFTER the follow hook, the same rule `useLocateMessage` follows
  // below: the card lands as a new row, and follow-to-bottom would otherwise
  // write the viewport back to the tail in the same commit and hide it.
  useRevealPendingAsk(items, keyOfSeqRef.current, listRef);

  // Locate-and-flash for history jumps (ADR-097) — declared AFTER the follow
  // hook so the center-scroll wins over follow-to-bottom on the jump commit.
  const highlightSeq = useLocateMessage(
    pendingLocateSeq,
    () =>
      activeGroupId &&
      useChatSessionStore.getState().clearLocate(activeGroupId),
    // The handle path is the only one: a folded row is not an item of its own
    // either, so its seq resolves through the layout's `keyOfSeq` to the block
    // that holds it (ADR-097).
    (seq) => {
      const key = keyOfSeqRef.current.get(seq);
      if (!key) return false;
      // `start`: the store parks the hit as firstPos, so the target is the
      // first loaded row — top of the viewport, no height estimates above it.
      return listRef.current?.scrollToKey(key, "start") ?? false;
    },
    // A locate parks the reader mid-history on purpose: take them out of
    // the follow, or the persistent anchor rides the next commit back to
    // the tail (a downward jump carries no scroll-event signal to do it).
    () => unpin(),
  );
  // message_id → sender index, so a reply with an empty `to` can name the
  // counterparty from the message it answers (`in_reply_to`'s `from`).
  const fromById = useMemo(() => {
    const m = new Map<string, string>();
    for (const r of [...(win?.older ?? []), ...(win?.tail ?? [])]) {
      if (r.meta?.message_id) m.set(r.meta.message_id, r.from);
    }
    return m;
  }, [win]);
  const hasMoreOlder = win ? win.firstPos > 0 : false;
  const hasMoreNewer = win ? win.lastPos < win.total - 1 : false;
  // Auto-pagination: scrolling into the top band fires the next older page;
  // reaching the bottom band (only after a locate parks the window mid-history)
  // pages back toward the newest. `VirtualRowList`'s `anchorTo: "end"` holds
  // the reading position as older rows land above.
  const handleStreamScroll = (event: UIEvent<HTMLDivElement>) => {
    const el = event.currentTarget;
    setScrolledFromTop(el.scrollTop > SCROLL_EDGE_SHADOW_THRESHOLD_PX);
    if (!activeGroupId || !win) return;
    if (hasMoreOlder && !win.loadingOlder && el.scrollTop <= 48) {
      void useChatSessionStore.getState().loadOlder(activeGroupId);
    }
    if (
      hasMoreNewer &&
      !win.loadingNewer &&
      contentBottomGap(el) <= 48
    ) {
      void useChatSessionStore.getState().loadNewer(activeGroupId);
    }
  };
  const agentParticipants = useMemo(() => {
    if (!group?.participants) return [];
    return group.participants
      .filter((p) => p.id !== me && (p.identity === "agent" || !p.identity))
      .map((p) => ({ id: p.id, name: nameOf(p.id).name }))
      .filter((p) => nameOf(p.id).isAgent);
  }, [group, me, nameOf]);
  // Everything the @ picker lists. Design 27 §5.3.1: @-ing an Agent wakes it,
  // @-ing a person is a mention that triggers nothing — but both are pickable,
  // so the picker shows every participant, not just agents. The fan-out
  // targets (`resolveMentions`) still run over `agentParticipants` alone.
  //
  // A `user_user` DM opts out entirely: with two people and no agent there is
  // nothing to wake and the only @-able target is the peer themselves, so an
  // autocomplete popup would be pure noise. Returning an empty candidate set
  // hides the picker and makes every send archive-only (see `submit`).
  const mentionParticipants = useMemo(() => {
    if (!group?.participants) return [];
    if (group.kind === "user_user") return [];
    return group.participants
      .filter((p) => p.id !== me)
      .map((p) => {
        const who = nameOf(p.id);
        return {
          id: p.id,
          name: who.name,
          isAgent: who.isAgent,
          avatarUrl: who.avatarUrl,
          builtinAvatarId: who.builtinAvatarId,
        };
      })
      .filter((p) => p.name);
  }, [group, me, nameOf]);

  // Candidates for the open popup: mentionable participants narrowed by the
  // typed query.
  const mentionCandidates = useMemo(
    () =>
      mention
        ? filterMentionCandidates(mentionParticipants, mention.query)
        : [],
    [mention, mentionParticipants],
  );

  // Keyboard nav changes the highlight index without the browser scrolling
  // the overflow container — follow the active row into view. `block:nearest`
  // is a no-op when the row is already visible, so mouse-wheel browsing is
  // untouched.
  useEffect(() => {
    if (!mention || mentionCandidates.length === 0) return;
    pickerRef.current
      ?.querySelector<HTMLElement>(`[data-mention-index="${mentionActive}"]`)
      ?.scrollIntoView({ block: "nearest" });
  }, [mentionActive, mention, mentionCandidates.length]);

  // Typing: the popup follows the text and the caret, hanging off the composer.
  const syncMention = useCallback((value: string, caret: number) => {
    setMention(detectMention(value, caret));
    setMentionActive(0);
  }, []);

  const pickMention = useCallback(
    (candidate: { id: string; name: string; isAgent: boolean }) => {
      const ta = textareaRef.current;
      if (!ta || !mention) return;
      const caret = ta.selectionStart ?? draft.length;
      const { value, caret: nextCaret } = applyMention(
        draft,
        caret,
        mention.start,
        candidate.name,
      );
      setDraft(value);
      setMention(null);
      // Every path leaves the caret just past the token, before anything else
      // renders. The WebView fires `select` when a focused textarea's value
      // changes under it, and a caret still sitting inside the old `@` makes the
      // picker re-open — the same question, asked twice, with the answer
      // already given.
      requestAnimationFrame(() => {
        ta.focus();
        ta.setSelectionRange(nextCaret, nextCaret);
      });
    },
    [draft, mention],
  );

  // ADR-106 revision 2026-11-04: "去续投" / a source-chip click locate the run's
  // block. The block is the newest `execution_round` row whose session matches;
  // its seq resolves through the layout's `keyOfSeq` to the virtual item, which
  // the list scrolls to. A run with no block in the loaded window answers with a
  // toast and no auto-paging (v1) — the navigation is best-effort, the reference
  // it was pointing at is already on the row regardless.
  const handleLocateRef = useCallback(
    (sessionId: string) => {
      const rows = rowsRef.current;
      let seq: number | null = null;
      for (const r of rows) {
        if (
          r.kind === "execution_round" &&
          r.meta?.agent_session_id === sessionId
        ) {
          seq = r.seq;
        }
      }
      if (seq === null) {
        showToast({
          type: "info",
          message: t("chatView.address.blockNotLoaded"),
        });
        return;
      }
      const key = keyOfSeqRef.current.get(seq);
      if (key) listRef.current?.scrollToKey(key, "center");
    },
    [t],
  );

  // Answering an addressing card (ADR-106 D6): re-send the human's OWN words
  // with the address they just chose, keyed by the original row's id so the
  // transcript keeps one message instead of narrating the decision twice.
  // The words being re-sent come from the service, not from `rowsRef`: a card
  // whose message sits outside the loaded window still has to answer, and the
  // window lookup returned silently when it missed (design 31 §6). Only the
  // click — which agent session, or new work — is the surface's.
  const answerCard = useCallback(
    async (card: ChatMessageRow, choice: CardChoice): Promise<boolean> => {
      if (!activeGroupId) return false;
      const cardId = card.meta?.message_id;
      if (!cardId) return false;
      const lookup = await fetchCardAnswer(activeGroupId, cardId);
      if (!lookup.ok) {
        // A round already settled the question (`already_answered`) settles
        // itself on the next projection read; `gone` cannot be re-delivered and
        // has to be said out loud.
        if (lookup.reason === "gone") {
          showToast({ type: "error", message: t("chatView.cardAnswerGone") });
        }
        return false;
      }
      const answer = answerWithChoice(lookup.facts, choice);
      if (!answer) return false;
      const targets = resolveMentions(answer.text, agentParticipants);
      // An agent's card came from one agent, so the answer must reach that
      // one: the original message may have named nobody, and an address that is
      // not a target of this send is refused by the Gateway rather than dropped.
      if (!targets.includes(answer.agentId)) {
        targets.push(answer.agentId);
      }
      // Awaited, not fired and forgotten: the card leaves on a click that
      // delivered and re-opens on one that did not, so the answer has to be the
      // POST's, not a promise made before it went out.
      return await useChatSessionStore
        .getState()
        .sendGroupText(
          activeGroupId,
          answer.text,
          targets,
          undefined,
          answer.attachmentIds,
          groupCardAddress(answer),
          // The card names one agent, and the send carries exactly that
          // mention list (ADR-106 revision 2026-11-08): the ladder's own
          // answer for these inputs is the target list, so it is asked here
          // rather than assumed.
          resolveExpectedResponders({ mentions: targets }),
        );
    },
    [activeGroupId, agentParticipants, t],
  );

  const submit = useCallback(async () => {
    const body = draft.trim();
    const attachmentIds = pendingAttachments.map((a) => a.id);
    // The lock is checked here too, not only on the button: Enter in the
    // textarea and every other call path reach the send through this function.
    if (
      (!body && attachmentIds.length === 0) ||
      !activeGroupId ||
      uploading ||
      composerLocked
    )
      return;
    const sentAttachments = pendingAttachments;
    const sentReplyTo = replyTarget?.id;
    clearComposerDraft();
    stickNow();
    const targets = resolveMentions(body, agentParticipants);
    // The claim's expected responders (ADR-106 revision 2026-11-08): the
    // delivery decision's own inputs, handed to the one function that writes
    // the ladder down — `resolveExpectedResponders`. The addressed row goes
    // over as the row itself, because whether it names a round at all is the
    // ladder's first question, and the window can simply not have it.
    const repliedRow = sentReplyTo
      ? rows.find((r) => r.meta?.message_id === sentReplyTo) ?? null
      : undefined;
    const responders = resolveExpectedResponders({
      mentions: targets,
      repliedRow,
    });
    const ok = await useChatSessionStore
      .getState()
      .sendGroupText(
        activeGroupId,
        body,
        targets,
        sentReplyTo,
        attachmentIds,
        undefined,
        responders,
      );
    if (ok) setReplyTarget(null);
    // Refund the composer on failure so nothing typed or attached is lost.
    // parkDraft also re-writes the cache so a leave-and-return after a failed
    // send still sees the refunded text.
    if (!ok) {
      parkDraft({ text: body, attachments: sentAttachments });
    }
  }, [
    draft,
    activeGroupId,
    agentParticipants,
    stickNow,
    pendingAttachments,
    replyTarget,
    uploading,
    composerLocked,
    rows,
    clearComposerDraft,
    parkDraft,
  ]);

  // ADR-138 D3: the deterministic close entry. The initiator asks the topic for
  // its conclusion through the ordinary mention path, so the request is one
  // durable row naming the topic (`panel_close` + `panel_root`); the Gateway
  // decides who may, and stamps the conclusion itself. Nothing is remembered
  // here — the button's audience is derived from the transcript.
  const closeTopic = useCallback(
    async (topic: { root: string; host: string | null }) => {
      if (!activeGroupId || !topic.host) return;
      const ok = await useChatSessionStore
        .getState()
        .sendGroupText(
          activeGroupId,
          t("groupChat.panelCloseRequest"),
          [topic.host],
          undefined,
          undefined,
          { panelCloseRoot: topic.root },
          resolveExpectedResponders({ mentions: [topic.host] }),
        );
      if (!ok) {
        showToast({ type: "error", message: t("groupChat.panelCloseFailed") });
      }
    },
    [activeGroupId, t],
  );

  // Upload each chosen file into the group's `files/` dir and stack a chip.
  // Shared by the paperclip picker and the paste handler (§4.2.1).
  const uploadFiles = useCallback(
    async (files: File[]) => {
      if (files.length === 0 || !activeGroupId) return;
      setUploading(true);
      try {
        for (const f of files) {
          const tracker = beginUpload(f);
          try {
            const meta = await useChatSessionStore
              .getState()
              .upload(activeGroupId, f, tracker.onProgress, tracker.signal);
            setPendingAttachments((prev) => [...prev, meta]);
          } finally {
            tracker.done();
          }
        }
      } catch (err) {
        console.warn("[GroupChatPanel] attachment upload failed:", err);
      } finally {
        setUploading(false);
      }
    },
    [activeGroupId, beginUpload],
  );

  const handleFilesChosen = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const files = Array.from(e.target.files ?? []);
    e.target.value = ""; // allow re-picking the same file
    await uploadFiles(files);
  };

  /** Insert `text` at the textarea's caret / selection range, then re-sync
   *  the mention picker against the new caret.
   *
   *  Reads the draft from the live textarea rather than from `draft` state, so
   *  the callback keeps ONE identity across keystrokes: the row renderers take
   *  its callers as props and are memoized against exactly that (render-perf
   *  plan L1). The no-textarea fallback appends functionally for the same
   *  reason — a stale `draft` capture would drop what was typed. */
  const insertTextAtCaret = useCallback(
    (text: string) => {
      const ta = textareaRef.current;
      if (!ta) {
        setDraft((prev) => prev + text);
        return;
      }
      const current = ta.value;
      const start = ta.selectionStart ?? current.length;
      const end = ta.selectionEnd ?? current.length;
      const next = current.slice(0, start) + text + current.slice(end);
      setDraft(next);
      const caret = start + text.length;
      requestAnimationFrame(() => {
        ta.focus();
        ta.setSelectionRange(caret, caret);
        syncMention(next, caret);
      });
    },
    [syncMention],
  );

  // Everything outside the pane that hands this composer something to say:
  // the screenshot overlay (the `+` menu and the global Alt+S hotkey both end
  // there), the workspace panel's crop/send-point, a PDF "attach whole". No
  // session id: only one composer is on screen. Same route as a paste — bytes
  // straight into the group's `files/` dir, no temp-file roundtrip.
  useChatComposerBridge((request) => {
    if (request.kind === "text") {
      insertTextAtCaret(request.text);
      return;
    }
    void uploadFiles([request.file]);
  });

  // Ctrl+V parity with the 1:1 chat surface: files, images and OS screenshots
  // paste into the attachment tray; plain text inserts at the caret. Shared
  // classification (`pasteDetect.ts`); preventDefault always runs so the
  // WebView's default paste never double-fires alongside our own handling.
  const handlePaste = async (e: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const cd = e.clipboardData;
    if (!cd) return;
    e.preventDefault();
    const outcome = await detectPaste(cd);
    switch (outcome.kind) {
      case "files": {
        const files: File[] = [];
        for (const p of outcome.paths) {
          try {
            const resp = await fetch(convertFileSrc(p));
            if (!resp.ok) throw new Error(`asset fetch → ${resp.status}`);
            const blob = await resp.blob();
            const name = p.replace(/^.*[\\/]/, "") || "attachment";
            files.push(
              new File([blob], name, {
                type: blob.type || "application/octet-stream",
              }),
            );
          } catch (err) {
            console.warn("[GroupChatPanel] clipboard file unreadable:", p, err);
          }
        }
        void uploadFiles(files);
        return;
      }
      case "image": {
        const type = outcome.blob.type || `image/${outcome.extension}`;
        const name = `screenshot-${Date.now()}.${outcome.extension}`;
        void uploadFiles([new File([outcome.blob], name, { type })]);
        return;
      }
      case "text":
        insertTextAtCaret(outcome.text);
        return;
      case "fileNames":
        insertTextAtCaret(outcome.names.join("\n"));
        return;
      case "nothing":
        return;
    }
  };

  const removeAttachment = (id: string) =>
    setPendingAttachments((prev) => prev.filter((a) => a.id !== id));

  // Address the composer to one round (ADR-106 D6 level 1). This is how a
  // `pause` card inside a block is continued and how a finished round gets a
  // follow-up: the human's next message carries the reference row's id, so the
  // delivery names the session without asking a model what the round was about.
  const handleReplyToRound = useCallback((rowId: string, quote: string) => {
    setReplyTarget({ id: rowId, quote });
    textareaRef.current?.focus();
  }, []);

  const participants = group?.participants ?? [];
  // Admin cross-account view: the panel lists groups the admin never joined.
  // Reading is allowed (server-side admin bypass), posting is not — hide the
  // composer and card actions for anyone who isn't a participant.
  const canPost = participants.some((p) => p.id === me);
  // The docked question's answer path — the same gate as everywhere else
  // (`cardAnswerFor`): only the person the card asked may answer it (D10), and
  // on this surface only a participant may answer anything at all — the same
  // read/write split the blocks get (`readOnly`). Stable identities, so the
  // dock does not re-render on every keystroke.
  const askHandler =
    canPost && askBlock ? cardAnswerFor(askBlock, me, answerCard) : undefined;
  const askChoose = useCallback(
    (choice: CardChoice) => {
      if (askHandler && askBlock?.pendingAsk) {
        askHandler(askBlock.pendingAsk, choice);
      }
    },
    [askBlock, askHandler],
  );

  // Right-click on an agent's avatar / name → the "@name" menu. No menu
  // without a composer: a read-only viewer has nowhere to put the mention.
  // `mentionMenu.openAt` is the hook's stable callback (deps `[]`), so this
  // handler keeps its identity across renders — the memoized rows take it
  // as a prop and must not re-render on every composer keystroke.
  const handleMentionContextMenu = useCallback(
    (e: ReactMouseEvent, id: string) => {
      if (!canPost) return;
      mentionMenu.openAt(e, { id });
    },
    [canPost, mentionMenu.openAt],
  );

  // Right-click an own unanswered archive-only bubble → pick a live agent to
  // re-address in place (patch mentions + deliver, same message_id).
  const handleAddressContextMenu = useCallback(
    (e: ReactMouseEvent, row: ChatMessageRow) => {
      if (!canPost || !activeGroupId) return;
      const already = new Set(row.meta?.mentions ?? []);
      if (!agentParticipants.some((p) => !already.has(p.id))) return;
      addressMenu.openAt(e, { row });
    },
    [activeGroupId, addressMenu.openAt, agentParticipants, canPost],
  );

  const addressMenuItems = useMemo<ContextMenuItem<{ row: ChatMessageRow }>[]>(() => {
    const row = addressMenu.payload?.row;
    if (!row || !activeGroupId) return [];
    const already = new Set(row.meta?.mentions ?? []);
    return agentParticipants
      .filter((p) => !already.has(p.id))
      .map((p) => {
        const meta = agentsMap[p.id]?.meta;
        const name = nameOf(p.id).name;
        return {
          key: `address:${p.id}`,
          // Reads `@<name>` with the participant's own avatar in front — the
          // same token the picker inserts, so the row needs no verb.
          icon: (
            <AgentAvatar
              agentId={p.id}
              displayName={name}
              avatarUrl={meta?.avatar ?? null}
              builtinAvatarId={meta?.builtin_avatar ?? null}
              size={14}
            />
          ),
          label: t("groupChat.mentionMenu", { name }),
          onClick: () => {
            void useChatSessionStore
              .getState()
              .addressGroupMessage(activeGroupId, row.meta?.message_id ?? "", [p.id])
              .then((ok) => {
                if (!ok) {
                  showToast({ type: "error", message: t("groupChat.addressFailed") });
                }
              });
          },
        };
      });
  }, [activeGroupId, addressMenu.payload, agentParticipants, agentsMap, nameOf, t]);

  // The menu's one item: drop `@<name> ` into the composer at the caret —
  // the same text the picker inserts, so the fan-out resolves it (see
  // `resolveMentions`). No icon: the label already reads `@<name>`, and an
  // @-icon next to it doubles the glyph.
  //
  // Right-clicking a participant is the same intent as picking it from the `@`
  // popup, so it inserts the same token — otherwise the two entry points would
  // deliver one gesture's worth of words as two different messages.
  const mentionMenuItems = useMemo<ContextMenuItem<{ id: string }>[]>(() => {
    const id = mentionMenu.payload?.id;
    if (!id) return [];
    const who = nameOf(id);
    return [
      {
        key: "mention",
        label: t("groupChat.mentionMenu", { name: who.name }),
        onClick: () => {
          insertTextAtCaret(`@${who.name} `);
        },
      },
    ];
  }, [insertTextAtCaret, mentionMenu.payload, nameOf, t]);

  if (!activeGroupId) return null;

  // The group address popup, opened only by typing `@` above the composer —
  // where the character was typed.
  const mentionPopup = mention && mentionCandidates.length > 0 && (
            <div
              onMouseDown={(e) => e.preventDefault()}
              className="w-64 overflow-hidden rounded-lg border border-border-outer bg-modal-surface shadow-xl"
            >
              <OverlayScrollbar
                ref={pickerRef}
                role="listbox"
                aria-label={t("groupChat.mentionLabel")}
                /** Inset from the shell so the cursor row's wash floats
                 *  inside the hairline. */
                className="px-1 py-1"
                maxHeight={224}
              >
                {mentionCandidates.map((c, i) => {
                  const meta = c.isAgent ? agentsMap[c.id]?.meta : undefined;
                  const avatar = c.isAgent ? (
                    <AgentAvatar
                      agentId={c.id}
                      displayName={c.name}
                      avatarUrl={meta?.avatar ?? null}
                      builtinAvatarId={meta?.builtin_avatar ?? null}
                      size={20}
                      className="shrink-0"
                    />
                  ) : (
                    <UserAvatar
                      displayName={c.name}
                      avatarUrl={c.avatarUrl}
                      builtinAvatarId={c.builtinAvatarId}
                      size={20}
                      className="shrink-0"
                    />
                  );
                  return (
                    <button
                      key={c.id}
                      type="button"
                      role="option"
                      data-mention-index={i}
                      aria-selected={i === mentionActive}
                      onClick={() => pickMention(c)}
                      onMouseEnter={() => setMentionActive(i)}
                      className={cn(
                        "flex w-full items-center gap-2 rounded px-3 py-1.5 text-left text-xs",
                        // The app-wide accent tint for the cursor row, not the
                        // neutral `--color-nav-item-hover` (icon controls only).
                        i === mentionActive
                          ? `${listRowSelected} text-text`
                          : "text-text-secondary",
                      )}
                    >
                      {avatar}
                      <span className="min-w-0 flex-1 truncate">
                        {c.name}
                      </span>
                    </button>
                  );
                })}
              </OverlayScrollbar>
            </div>
  );


  return (
    <div className={cn(CAPSULE_PANE_CN, "min-w-0 flex-1 bg-chat-body")}>
      {/* The group's tab strip — `SessionTabBar`'s geometry (same constant, same
          TabItem underline, same ScrollableTabBar) over a different tab model:
          the pinned group conversation first, then the member execution
          sessions a capsule opened. The group's / DM's own name and avatar live
          in the title bar's centre capsule, so the pinned tab is the generic
          label rather than the group's name. */}
      <GroupChatTabBar
        groupLabel={t("groupChat.tabLabel")}
        tabs={groupTabs?.tabs ?? NO_GROUP_TABS}
        active={execTab}
        onSelectGroup={() => activeGroupId && selectGroupTab(activeGroupId)}
        onSelect={(tab) => activeGroupId && selectExecTab(activeGroupId, tab)}
        onClose={(tab) => activeGroupId && closeExecTab(activeGroupId, tab)}
        onOpenChatHistory={() => setHistoryOpen(true)}
      />

      {/* ADR-135 §9.10 R2 #7: Source citations share ExecSessionCapsuleBar's
          strip (back + closable capsules + horizontal scroll). Stays mounted
          while any capsule is pinned; back only clears the foreground. */}
      {chatSources.length > 0 && (
        <SessionCapsuleStrip
          testId="chat-source-capsule-bar"
          capsuleTestId="chat-source-capsule"
          backTestId="chat-source-back"
          items={chatSources.map((c) => ({
            id: chatSourceKey(c),
            label: c.label,
            title: c.sessionId,
          }))}
          activeId={activeChatSourceId}
          onBack={() => setActiveChatSourceId(null)}
          onSelect={(id) =>
            setActiveChatSourceId((cur) => (cur === id ? null : id))
          }
          onClose={(id) => {
            setChatSources((prev) =>
              prev.filter((c) => chatSourceKey(c) !== id),
            );
            setActiveChatSourceId((cur) => (cur === id ? null : cur));
          }}
          backLabel={t("subagent.backToParent")}
          closeLabel={(label) => t("subagent.closeCapsule", { name: label })}
        />
      )}

      {/* Everything under the strip: the group surface stays MOUNTED while a
          member tab is in front (the exec surface is laid over it, the same
          overlay shape the citation hop uses). Unmounting it instead would send
          its FollowController + VirtualRowList geometry back to a fresh mount,
          and the reader's place in the group transcript would be gone every
          time they glanced at a member session. */}
      <div className="relative flex min-h-0 flex-1 flex-col">
      {/* Message stream — a relative box so the "back to bottom" arrow floats
          over the list (and above the composer), matching the execute-session
          affordance. No "to top" arrow: a Chat session grows without bound, so
          jumping to the head would page through the whole history. */}
      <div className="relative flex min-h-0 flex-1 flex-col">
        {scrolledFromTop && <ScrollEdgeShadow />}
        <OverlayScrollbar
          ref={setViewport}
          className={`py-2 ${TRANSCRIPT_VIEWPORT_ANCHOR_CLASS}`}
          onViewportScroll={handleStreamScroll}
        >
          {hasMoreOlder && (
            // Fixed band height: the banner sits ABOVE the virtualizer, so a
            // spinner↔label swap that changes height is a scroll jump the
            // end-anchor cannot see. h-6 matches the spinner+label line.
            <div className="flex h-6 items-center justify-center text-10 text-text-tertiary">
              {win?.loadingOlder ? (
                <span className="inline-flex items-center justify-center gap-1.5">
                  <Loader2 className="h-3 w-3 animate-spin" />
                  {t("chatHistory.loadingEarlier")}
                </span>
              ) : (
                <span>{t("chatHistory.scrollForEarlier")}</span>
              )}
            </div>
          )}
          {items.length === 0 && (
            <div className="flex h-full items-center justify-center text-xs text-text-tertiary">
              {t("groupChat.empty")}
            </div>
          )}
          {/* Virtualized transcript window (render-perf L2) — see AgentChatView.
            `key` remounts the shell on group switch (stale-offset contract). */}
          <VirtualRowList
            key={activeGroupId}
            ref={listRef}
            items={items}
            keyOf={virtualKeyOf}
            scrollContainerRef={containerRef}
            followBottom={atBottom}
            estimateSize={virtualEstimate}
            rowAttrs={virtualAttrs}
            rowClassName={(item) =>
              cn(
                "scroll-mt-2 transition-colors",
                highlightSeq !== null &&
                  seqsByItem.get(virtualKeyOf(item))?.has(highlightSeq) &&
                  "bg-[var(--color-accent)]/10",
              )
            }
            renderItem={(item) => {
              const row = item.kind === "row" ? item.row : null;
              return (
                <GroupItemView
                  item={item}
                  me={me}
                  chatSessionId={activeGroupId}
                  nameOf={nameOf}
                  triggerFrom={
                    row?.meta?.in_reply_to
                      ? fromById.get(row.meta.in_reply_to)
                      : undefined
                  }
                  readOnly={!canPost}
                  onMentionContextMenu={handleMentionContextMenu}
                  onAddressContextMenu={
                    canPost ? handleAddressContextMenu : undefined
                  }
                  onChooseCard={
                    canPost ? cardAnswerFor(item, me, answerCard) : undefined
                  }
                  entries={entries}
                  onOpenExec={openExecSession}
                  onLocateRef={handleLocateRef}
                  onOpenCitation={openCitation}
                  panel={panelsByItem.get(virtualKeyOf(item))}
                  delegations={anchoredEvents.get(item)}
                />
              );
            }}
          />
          {/* The one "still working" statement this surface may add for
            itself: a send THIS device made has not been answered yet. The
            claim starts at that send's response id and ends at the first row
            answering it (the round's reference row, an agent's own reply, a
            receipt) or on a deadline — never at a shape read off the
            transcript, which is how a dead node used to look alive, and never
            longer than the turn it speaks for. Whether an agent is chewing on
            a round is a fact about the ROUND, and the round speaks for itself
            inside its block (ADR-106 D9).
            ADR-106 revision (2026-11-08, the turn header): while the claim is
            live and its expected responders all resolve, the wait wears their
            faces — the mention list / the replied round's agent are the
            delivery decision's inputs, not guesses read off the transcript,
            and any re-route or failure closes the claim with the row that
            states it. The POST-in-flight moment and an unresolved identity
            keep the generic centered line.
            Rev. (2026-11-12, the activity word): when the run this Chat
            anchors is reporting a live phase, the word says what it is doing
            rather than repeating one sentence for the whole turn — and a
            fan-out gets no word at all, because naming one member's tool for
            a turn addressed to several is the same guess §5.3.1 already
            refuses. Liveness, deadline and takeover anchor are untouched. */}
          {turnWaiting && (
            turnLive && turnHeaderIdentities.length > 0 ? (
              <ChatTurnHeader
                identities={turnHeaderIdentities}
                text={
                  waitActivity.specific
                    ? waitActivity.text
                    : t("chatView.notice.pendingTurnGeneric")
                }
              />
            ) : (
              <ChatTurnStatusLine
                className="px-4"
                live
                text={
                  waitActivity.specific
                    ? waitActivity.text
                    : t("chatView.notice.pendingTurnGeneric")
                }
              />
            )
          )}
          {hasMoreNewer && (
            <div className="py-2 text-center text-10 text-text-tertiary">
              {win?.loadingNewer ? (
                <span className="inline-flex items-center justify-center gap-1.5">
                  <Loader2 className="h-3 w-3 animate-spin" />
                  {t("chatHistory.loadingNewer")}
                </span>
              ) : (
                <button
                  type="button"
                  className="inline-flex items-center gap-1 hover:text-text-secondary"
                  onClick={() =>
                    activeGroupId &&
                    void useChatSessionStore.getState().loadNewer(activeGroupId)
                  }
                >
                  <ChevronDown size={12} />
                  {t("chatHistory.jumpToLatest")}
                </button>
              )}
            </div>
          )}
          {/* The blank below the last row — the LAST content of the scroll
              container, so the bottom every anchor writes to is the bottom
              of the blank, not the bottom of the last bubble. See
              ../../lib/transcriptBottomSpace.ts. */}
          {items.length > 0 && <TranscriptBottomSpace />}
        </OverlayScrollbar>
        {/* Back-to-bottom arrow — visible only while the reader has scrolled
            up off the tail (and there is content). Same treatment as the
            execute-session button: default-reduced opacity, full on hover. */}
        {atBottom === false && items.length > 0 && (
          <button
            onClick={stickNow}
            className="absolute bottom-3 right-4 z-10 rounded-full bg-surface-hover border border-border-outer shadow-md p-1.5 opacity-40 hover:opacity-100 focus-visible:opacity-100 hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15 transition-all animate-in fade-in zoom-in"
            aria-label={t("chatPanel.ariaLabelScrollToBottom")}
          >
            <ChevronsDown className="h-4 w-4 text-text-tertiary" />
          </button>
        )}
        {/* ADR-135 §9.10 R2 #7: group → member chat Source hop — read-only
            overlay landed on the cited row. Chrome lives in the capsule strip
            above (`SessionCapsuleStrip`); this view is hideChrome like the
            exec-surface child. Chat → Execute itself is a jump to the
            member's primary exec tab (`openExecSession`), not a second
            overlay. */}
        {activeChatSource && (
          <div className="absolute inset-0 z-20">
            <ChildSessionView
              agentId={activeChatSource.agentId}
              // The chat host is a subagent like any other (ADR-135 D20); its
              // name is the runtime's `CHAT_SUBAGENT_NAME`.
              target={{ name: "chat", sessionId: activeChatSource.sessionId }}
              citeSeq={activeChatSource.seq}
              hideChrome
            />
          </div>
        )}
      </div>

      {/* The composer area. `relative` so the router's open question can be
          docked over its edge (ADR-106 revision 2026-11-11) — the reader sees
          it without hunting for the run it asks about, and the input stays
          clear. */}
      <div className="relative shrink-0">
        <ChatAskDock
          card={askBlock?.pendingAsk ?? null}
          onChoose={askHandler ? askChoose : undefined}
        />
        <RoundCardDock
          docked={dockedCard}
          chatSessionId={activeGroupId}
          canAnswer={canPost}
          reload={reloadBlocks}
          onReplyToRound={handleReplyToRound}
        />
        {!canPost ? (
          <div className="mx-6 mb-3 rounded-xl border border-chat-input-border bg-chat-input-bg px-3 py-2 text-center text-10 text-text-tertiary">
            {t("groupChat.readOnly")}
          </div>
        ) : (
          /* The 1:1 chat's raised capsule (22px radius, `chat-input-top`
             fill, card shadow) with the message's own chips INSIDE it:
             reply / address / attachments, then one text row. There is no strip
             below — group chat has no model / reasoning / workspace / read
             visibility to put there, since a turn executes on the participant's
             own session config, so the capsule is the whole composer. */
          <>
            {/* ADR-138 D10: topic capsules sit above the composer (and above
                any todo strip), not inside the input. ✕ = initiator close. */}
            {myOpenTopics.length > 0 && (
              <div className="mx-6 mb-2 flex flex-wrap items-center gap-1.5">
                {myOpenTopics.map((topic) => (
                  <button
                    key={topic.root}
                    type="button"
                    data-testid="panel-close-button"
                    disabled={composerLocked || uploading || !topic.host || topic.requested}
                    onClick={() => void closeTopic(topic)}
                    title={t("groupChat.panelCloseTitle")}
                    className={composerChip}
                  >
                    {topicCapsuleLabel(topic.root, topic.topicNo)}
                    <span className="ml-1 opacity-70" aria-hidden>
                      ✕
                    </span>
                  </button>
                ))}
              </div>
            )}
          <div className={cn(COMPOSER_WRAP_CN, COMPOSER_SHELL_CN)}>
            <input
              ref={fileInputRef}
              type="file"
              multiple
              className="hidden"
              onChange={handleFilesChosen}
            />
            {replyTarget && (
              <div className="flex items-center gap-1 px-3 pt-2">
                <span className={composerChip}>
                  {t("chatView.replyingTo")} {replyTarget.quote.slice(0, 30)}
                  <button
                    type="button"
                    onClick={() => setReplyTarget(null)}
                    className="ml-0.5 inline-flex items-center justify-center rounded-sm hover:bg-[var(--color-accent)]/15"
                    aria-label={t("chatView.cancelReply")}
                  >
                    ×
                  </button>
                </span>
              </div>
            )}
            {/* Pending-attachment tray — chips with a remove affordance,
                same grammar as the 1:1 chat composer. */}
            {(uploadingFiles.length > 0 || pendingAttachments.length > 0) && (
              <div className="flex flex-wrap items-center gap-1.5 px-3 pb-2 pt-1">
                <UploadingFileChips
                  files={uploadingFiles}
                  onCancel={cancelUpload}
                />
                {pendingAttachments.map((a) => (
                  <ChatAttachmentChip
                    key={a.id}
                    chatSessionId={activeGroupId}
                    attachment={a}
                    onRemove={() => removeAttachment(a.id)}
                    removeLabel={t("chatPanel.removeAttachment")}
                  />
                ))}
              </div>
            )}
            <div className="absolute bottom-full left-3 z-20 mb-2">
              {mentionPopup}
            </div>
            {/* Text row — the 1:1 chat composer's grammar: `+` on the
                left (attach and screenshot inside it), the field between,
                ledger read + send on the right. One line tall until the draft wraps, then it grows to
                six lines and scrolls (`useAutoGrowTextarea`).

                Unlike the 1:1 composer there is no strip below the card: group
                chat has no model / reasoning / workspace / visibility to put
                there (the turn's execution config comes from the participant's
                own session), so the card is the whole composer. */}
            <div className="flex items-end gap-1.5 p-0">
              {/* The 1:1 composer's `+` menu, message-only: attach and
                  screenshot live one click apart instead of eating two circles
                  of a narrow strip. A group turn carries no execution config to
                  switch (`scope="message"`), so the config rows drop out. */}
              <ComposerPlusMenu
                scope="message"
                disabled={uploading || sending}
                onPickAttachments={() => fileInputRef.current?.click()}
                onPickScreenshot={() => void startScreenshot()}
                buttonClassName={cn(toolbarIconButton, composerPlusButton)}
              />
              {/* The textarea is a flex item here, so the overlay host takes
                  over its flex sizing (`min-w-0 flex-1`) — a bare `relative`
                  div would shrink the composer to its content width. */}
              <div className={cn(OVERLAY_SCROLL_HOST_CLASS, "min-h-0 min-w-0 flex-1")}>
                <textarea
                  ref={textareaRef}
                  rows={1}
                  value={draft}
                  onChange={(e) => {
                    const v = e.target.value;
                    setDraft(v);
                    syncMention(v, e.target.selectionStart ?? v.length);
                  }}
                  onSelect={(e) => {
                    const ta = e.currentTarget;
                    syncMention(ta.value, ta.selectionStart ?? ta.value.length);
                  }}
                  onKeyDown={(e) => {
                    // While the picker is open it owns Enter / arrows / Tab / Esc
                    // — Enter picks the highlighted member instead of sending.
                    if (mention && mentionCandidates.length > 0) {
                      if (e.key === "ArrowDown") {
                        e.preventDefault();
                        setMentionActive(
                          (i) => (i + 1) % mentionCandidates.length,
                        );
                        return;
                      }
                      if (e.key === "ArrowUp") {
                        e.preventDefault();
                        setMentionActive(
                          (i) =>
                            (i - 1 + mentionCandidates.length) %
                            mentionCandidates.length,
                        );
                        return;
                      }
                      if (e.key === "Enter" || e.key === "Tab") {
                        e.preventDefault();
                        const pick =
                          mentionCandidates[mentionActive] ??
                          mentionCandidates[0];
                        if (pick) pickMention(pick);
                        return;
                      }
                      if (e.key === "Escape") {
                        e.preventDefault();
                        setMention(null);
                        return;
                      }
                    }
                    if (e.key === "Enter" && !e.shiftKey) {
                      e.preventDefault();
                      void submit();
                    }
                  }}
                  placeholder={
                    agentParticipants.length
                      ? t("groupChat.placeholderWithMentions")
                      : t("groupChat.placeholder")
                  }
                  aria-label={t("groupChat.send")}
                  disabled={composerLocked}
                  onPaste={handlePaste}
                  className={cn(
                    "block min-h-0 w-full resize-none border-0 bg-transparent py-[5px] px-1.5 leading-[22px] outline-none placeholder:text-text-disabled disabled:cursor-not-allowed disabled:opacity-50 overflow-y-auto",
                    OVERLAY_SCROLL_VIEWPORT_CLASS,
                  )}
                  style={{ fontSize: "var(--ui-font-size, 0.875rem)", height: COMPOSER_FIELD_ONE_LINE_PX }}
                />
                <OverlayScrollTarget targetRef={textareaRef} />
              </div>
              <div className="flex shrink-0 items-center gap-1">
                {/* Per-chat ledger read (plan §4.6 phase two): one row per
                    agent participant, merged client-side. A human-only DM
                    has no agent roster and the button hides itself. */}
                <ChatUsageIcon
                  agentIds={agentParticipants.map((p) => p.id)}
                  chatSessionId={activeGroupId ?? ""}
                  resolveWho={nameOf}
                  citedHostByAgent={citedHostByAgent}
                  pollWhileMissing={
                    turnWaiting &&
                    agentParticipants.some((p) => !hostByResponder[p.id] && !citedHostByAgent[p.id])
                  }
                />
                <Tooltip content={t("groupChat.send")} variant="plain">
                  <button
                    type="button"
                    onClick={() => void submit()}
                    disabled={
                      (!draft.trim() && pendingAttachments.length === 0) ||
                      composerLocked ||
                      uploading
                    }
                    aria-label={t("groupChat.send")}
                    className={cn(toolbarIconButton, composerSendButton, uploading && "opacity-50")}
                  >
                    <Send size={16} />
                  </button>
                </Tooltip>
              </div>
            </div>
          </div>
          </>
        )}
      </div>

      {activeGroupId && (
        <ChatHistoryDialog
          open={historyOpen}
          onClose={() => setHistoryOpen(false)}
          chatSessionId={activeGroupId}
          resolveName={(id) => nameOf(id).name}
        />
      )}
      {/* The "@name" menu — one for the whole panel, opened from any
          participant's avatar / name in the transcript. */}
      <ContextMenu
        isOpen={mentionMenu.isOpen}
        menuProps={mentionMenu.menuProps}
        items={mentionMenuItems}
        payload={mentionMenu.payload}
        selectionAtOpen={mentionMenu.selectionAtOpen}
        onClose={mentionMenu.close}
        compact
      />
      {/* Re-address an own unanswered archive-only bubble — pick a live agent
          participant to patch mentions + deliver in place (same message_id). */}
      <ContextMenu
        isOpen={addressMenu.isOpen}
        menuProps={addressMenu.menuProps}
        items={addressMenuItems}
        payload={addressMenu.payload}
        selectionAtOpen={addressMenu.selectionAtOpen}
        onClose={addressMenu.close}
        compact
      />

      {/* The member execution session, in front: the SAME surface the 1:1 page
          renders for an exec tab — capsule bar + `ChatPanel`, composer, model
          menu, usage and every approval / question card included. The pane
          scope pins the (bot, session) pair this tab names, so the panel reads
          that member instead of the globally selected agent. Keyed on the pair:
          a tab switch is a different session's geometry (AgentPage's rule). */}
      {execTab && (
        <div className="absolute inset-0 z-30 flex min-h-0 flex-col bg-chat-body">
          <ChatPaneScopeProvider value={execTab}>
            <DelegationCapsuleBar agentId={execTab.agentId} />
            <ChatPanel key={`${execTab.agentId}:${execTab.sessionId}`} embedded />
          </ChatPaneScopeProvider>
        </div>
      )}
      </div>
    </div>
  );
}
