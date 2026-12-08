import React, { useState, useCallback, useEffect, useRef, useMemo } from "react";
import { Copy, ChevronDown, ChevronRight, Wrench, AlertTriangle, RotateCcw } from "lucide-react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import type { ChatMessage } from "../../lib/types";
import { BranchCard } from "./BranchCard";
import type { BranchCoords } from "../../lib/branchCards";
import { useTranslation } from "../../i18n/useTranslation";
import { useAgentStore } from "../../stores/agentStore";
import { useChatStore } from "../../stores/chatStore";
import { useWorkspaceStore } from "../../stores/workspaceStore";
import { ThinkBlock } from "./ThinkBlock";
import { MermaidBlock } from "./MermaidBlock";
import { CompactionCard } from "./CompactionCard";
import {
  ShellJobCompletedCard,
  shellJobCompletedFromMeta,
} from "./ShellJobCompletedCard";
import {
  SubagentCompletedCard,
  subagentCompletedCardProps,
} from "./SubagentCompletedCard";
import { UserAvatar } from "../common/UserAvatar";
import { AgentAvatar } from "../common/AgentAvatar";
import { AttachmentChipRow } from "./AttachmentChipRow";
import { openAttachedRef } from "../../lib/openWorkspaceRef";
import { markdownUrlTransform } from "../editor/markdownLinkResolver";
import { chatMarkdownComponents, CHAT_MARKDOWN_SHELL_CLASS, ChatMarkdown } from "./ChatMarkdown";
import { IntentDisplayBody } from "./IntentDisplayBody";
import type { AttachedItem } from "../../lib/types";
import {
  ContextMenu,
  useContextMenu,
  type ContextMenuItem,
} from "../common/ContextMenu";
import { copySelectionOrFallback, snapshotSelection } from "../../lib/clipboard";
import { resendUserMessageText } from "../../lib/resendUserMessage";
import { useActiveSessionReadOnly } from "../../lib/session-write-access";
import { BubbleMetaActions } from "./BubbleMetaActions";
import { formatBubbleTime } from "../../lib/formatTime";
import { bubbleMetaAnchor } from "./bubbleMetaAnchor";
import {
  peerSpeakerId,
  speakerBubbleClass,
  speakerRendersMarkdown,
  type SpeakerKind,
} from "./speakerBubble";
import { isPmDispatchTurn } from "./pmDispatch";
import { SpeakerBadge } from "./speakerNames";
import { PeerAgentBubble } from "./PeerAgentBubble";
import { bubbleShapeClass } from "./bubbleShape";

// ── Utilities ─────────────────────────────────────────────────────────

/**
 * Strip common leading whitespace from multi-line strings.
 * Useful when a code block arrives indented inside a list item.
 */
function dedent(code: string): string {
  const lines = code.split("\n");
  const nonEmpty = lines.filter((l) => l.trim().length > 0);
  if (nonEmpty.length === 0) return code.trim();

  const minIndent = Math.min(
    ...nonEmpty.map((l) => l.match(/^ */)?.[0].length ?? 0),
  );
  return lines.map((l) => l.slice(minIndent)).join("\n").trim();
}

/**
 * Split streaming markdown content by mermaid code blocks so that
 * ReactMarkdown never sees the ```mermaid fences — it would otherwise
 * misparse them during streaming (e.g. swallowing the first diagram
 * into a larger "markdown"-language code block).
 *
 * Text segments → ReactMarkdown
 * Mermaid blocks → MermaidBlock (no fence, no indentation confusion)
 */
const StreamMarkdown = React.memo(function StreamMarkdown({ content }: { content: string }) {
  // Split on ```mermaid ... ``` (non-greedy, handles indented closing fences)
  const segments = content.split(/(```mermaid\n[\s\S]*?\n[ \t]*```)/g).filter(Boolean);

  if (segments.length <= 1) {
    // Fast path: no mermaid blocks at all
    return (
      <ReactMarkdown remarkPlugins={[remarkGfm]} urlTransform={markdownUrlTransform} components={chatMarkdownComponents}>
        {content}
      </ReactMarkdown>
    );
  }

  return (
    <>
      {segments.map((seg, i) => {
        const mermaidMatch = seg.match(/^```mermaid\n([\s\S]*?)\n[ \t]*```$/);
        if (mermaidMatch) {
          const code = dedent(mermaidMatch[1]);
          return <MermaidBlock key={i} chart={code} />;
        }
        return (
          <ReactMarkdown key={i} remarkPlugins={[remarkGfm]} urlTransform={markdownUrlTransform} components={chatMarkdownComponents}>
            {seg}
          </ReactMarkdown>
        );
      })}
    </>
  );
}, (prev, next) => prev.content === next.content);


// ── Message Bubble ────────────────────────────────────────────────────

/** Single message bubble */
const MessageBubble = React.memo(function MessageBubble({
  message,
  currentSessionId,
  liveUserName: liveUserNameProp,
  liveUserAvatarUrl,
  liveUserBuiltinAvatarId,
  speakerKind = "user",
  senderAgentId = null,
  senderAgentVersion = null,
  branchCoords = null,
}: {
  message: ChatMessage;
  currentSessionId: string;
  /** ADR-129 §十: the address an archive card's L2/L3 reads go to. The chat is
   *  already inside this agent's session — this is the same pair ExploreBlock
   *  sends, just resolved here instead of one layer down. */
  branchCoords?: BranchCoords | null;
  liveUserName?: string;
  liveUserAvatarUrl?: string | null;
  liveUserBuiltinAvatarId?: string | null;
  /**
   * What KIND the speaker on the `user` side of this session is. The
   * execution session writes every inbound turn — a human's message, an
   * Agent's intent — as a `user` entry, so the role alone cannot answer that;
   * `ChatPanel` resolves it from the session's `initiator` (ADR-076 §决策 4).
   * It decides the bubble's skin and whether its body is parsed as markdown
   * (`speakerBubble.ts`). Defaults to `"user"`: a caller that has no initiator
   * fact is rendering a person.
   */
  speakerKind?: SpeakerKind;
  /** The initiator's agent instance id when `speakerKind` is `"agent"`.
   *  `AgentAvatar` needs it as its deterministic seed / cache key. */
  senderAgentId?: string | null;
  /** The initiator agent's package version, for `AgentAvatar`'s `?v=` cache
   *  bust. Ignored for a person. */
  senderAgentVersion?: string | null;
}) {
  // Convergent model: content always comes from the frozen message.
  const displayContent = message.content;
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  // Use CSS custom property for font size — set once in store, global effect
  const fontSizeStyle = { fontSize: "var(--ui-font-size, 0.875rem)" };
  // Renderer + skin both follow the SPEAKER, decided once here so the two
  // cannot be configured apart (`speakerBubble.ts`).
  //
  // A display projection only exists on an agent-written turn, so it settles the
  // speaker even though the row's ROLE is `user`: an execution session writes
  // every inbound turn as `user` (design 27 §5.4.5), and painting an Agent's
  // markdown inside the accent bubble is the "user text turned black" defect.
  // The avatar and name deliberately keep following `speakerKind` — who SENT
  // the turn is a separate fact the projection does not carry yet.
  //
  // A PM dispatch settles it the same way, for the same reason: its words are
  // the PM's generated Markdown, spoken in the task owner's name — nobody typed
  // them, so they are speech (and wear the speech skin), not literal text.
  const speaker: SpeakerKind = message.display || isPmDispatchTurn(message)
    ? "agent"
    : speakerKind;
  // Plan D3: whose voice this line is in — `SpeakerBadge` decides whether
  // there is anything to say (nothing, for an ordinary turn), and says NAMES
  // rather than the ids the record carries (resolved in `speakerNames.ts`).
  const asAgentSpeech = speakerRendersMarkdown(speaker);
  // Narrowed once, so the avatar branch below has a non-null instance id.
  const senderAgent = speakerKind === "agent" ? senderAgentId : null;
  // What a person reads is what Copy falls back to (design 27 §5.4.5): the
  // Runtime's display projection when the turn has one, the stored body
  // otherwise. Resend keeps using `content` — it re-sends the turn as it was
  // recorded, machine text included.
  const readableBody = message.display?.body || message.content;
  // Whether this session may be written to at all — gates the two re-send
  // entry points (right-click menu, hover icon). Read from the hook, not
  // passed down: see `session-write-access.ts`.
  const readOnlySession = useActiveSessionReadOnly();
  // Live names — received as props from ChatPanel so React.memo can detect
  // profile changes (name/avatar edits update all rendered bubbles instantly).
  const liveUserName = liveUserNameProp ?? message.senderDisplayName;

  // ── Right-click context menu ──────────────────────────────────────────
  // Unified hook + component handles open/close/portal/position/escape.
  // The legacy in-component implementation carried two bugs:
  //   1. `handleContextMenu` read `window.getSelection()` at right-click
  //      time and used it to gate the Copy item — but a bare right-click
  //      creates no selection, so the item was always disabled until the
  //      user pre-drag-selected some text first.
  //   2. `handleCopy` re-read `window.getSelection()` inside the button's
  //      onClick. WKWebView / WebKit clear the page selection the moment
  //      a `<button>` gains focus on mouseup, so by the time onClick
  //      fired the selection string was empty and nothing got copied.
  // Both bugs are fixed here by snapshotting the selection at
  // right-click time (in `useContextMenu`) and forwarding it via
  // `selectionAtOpen`. See `src/lib/clipboard.ts` and
  // `src/components/common/ContextMenu/useContextMenu.ts` for the
  // cross-cutting implementation.
  const menu = useContextMenu();

  // ── Attachment chip handlers ────────────────────────────────────────
  // Stable per (currentSessionId) so re-renders don't churn React.memo
  // peers. Reads agentId / workspaceId via `getState()` to avoid wiring
  // every store into the bubble's reactive deps — same pattern used by
  // the `<a>` markdown-link handler further down.
  const handleChipClick = useCallback((item: AttachedItem) => {
    const agentId = useAgentStore.getState().selectedAgentId;
    if (!agentId) return;
    const workspaceId = useWorkspaceStore.getState().getSessionWorkspaceId(currentSessionId);
    void openAttachedRef({ item, agentId, currentWorkspaceId: workspaceId });
  }, [currentSessionId]);

  const handleChipRemove = useCallback(() => {
    const agentId = useAgentStore.getState().selectedAgentId;
    if (!agentId) return;
    useChatStore.getState().removeMessageAttachment(agentId, currentSessionId, message.id);
  }, [currentSessionId, message.id]);

  // ── Resend handler (user bubbles only) ─────────────────────────────
  // Reuses `sendMessage` which already handles message-id allocation,
  // optimistic insert, attached-item clearing and MQTT publish.  Reading
  // agentId via `getState()` keeps this callback's deps narrow and
  // stable — same pattern used by the chip handlers above.
  const handleResend = useCallback(() => {
    // The rule lives in `resendUserMessageText`, shared with the hover-meta
    // resend and the with-parts bubble, so the two entry points — and the
    // two user bubbles — cannot drift apart.
    resendUserMessageText(message.content);
  }, [message.content]);

  // ── Copy handler ────────────────────────────────────────────────────
  // Copies whatever the user had selected when the menu opened. If the
  // user right-clicked without selecting anything first, fall back to the
  // whole message body — matches the macOS / Windows "right-click →
  // Copy" expectation. The selection snapshot is captured in
  // `useContextMenu.openAt` BEFORE button focus can clear it (the root
  // cause of the original bug).
  const handleCopy = useCallback((selectionAtOpen: string) => {
    void copySelectionOrFallback(selectionAtOpen || (readableBody ?? ""));
  }, [readableBody]);

  // ── Menu items ──────────────────────────────────────────────────────
  // useMemo keeps the array stable across renders — important because
  // `<ContextMenu>` is a child of the React.memo-wrapped MessageBubble;
  // a fresh array each render would force ContextMenu to re-render every
  // time even when nothing relevant changed. Items only depend on
  // content (Copy / Resend need it) and the two translation keys.
  const items = useMemo<ContextMenuItem[]>(() => {
    const list: ContextMenuItem[] = [];

    // Copy is always present on bubbles that have content. The Copy
    // action uses the selection-at-open snapshot from the click context,
    // so it works whether or not the user pre-selected text.
    if (message.content) {
      list.push({
        key: "copy",
        icon: <Copy size={14} />,
        label: t("chatPanel.copy"),
        onClick: ({ selectionAtOpen }) => {
          // WebKit guard (see `useEffect` above): we snapshotted the
          // selection at the CAPTURE phase of right-button mousedown,
          // BEFORE WebKit's auto word-select ran. If the snapshot equals
          // the contextmenu-time selection, the user had nothing
          // pre-selected and the non-empty value is purely WebKit noise
          // — pass an empty string so `handleCopy` falls back to the
          // whole message body.
          const hadUserSelection =
            selectionAtMousedownRef.current.length > 0 &&
            selectionAtMousedownRef.current !== selectionAtOpen;
          const userSelection = hadUserSelection ? selectionAtOpen : "";
          void handleCopy(userSelection);
        },
      });
    }

    // Resend is user-bubble-only. No disabled state — either the
    // message has content (we got past the `if` above) or the item is
    // not rendered at all.
    //
    // It is also a session WRITE, so it takes the same gate as the hover
    // icon (`session-write-access.ts`: the control asks, nothing threads it).
    // Offering it here while the icon is hidden would leave the menu and the
    // bubble disagreeing about whether this session can be written to — the
    // half-enabled toolbar that file exists to prevent.
    if (message.type === "user" && message.content && !readOnlySession) {
      list.push({
        key: "resend",
        icon: <RotateCcw size={14} />,
        label: t("chatPanel.resend"),
        onClick: () => handleResend(),
      });
    }

    return list;
  }, [message.content, message.type, handleCopy, handleResend, t, readOnlySession]);

  // Common right-click trigger — bound to whichever layout wrapper the
  // message type uses (see each branch below). No payload: items read
  // what they need from their closures (message, handlers).
  const onContextMenu = useCallback(
    (e: React.MouseEvent) => menu.openAt(e),
    [menu],
  );

  // ── WebKit auto-selection guard ───────────────────────────────────────
  // Bug: WebKit / WKWebView (macOS Tauri) auto-selects the word under
  // the cursor on right-click as a native context-menu prep step. By the
  // time `contextmenu` fires, `window.getSelection()` is non-empty even
  // when the user did NOT pre-select anything — and `copySelectionOrFallback`
  // never falls back to the whole message body. Symptom: right-clicking a
  // user bubble copies just one or two characters.
  //
  // Detection strategy: WebKit's word-select happens as the default
  // action of the right-click `mousedown`. To capture the user's TRUE
  // selection (the one that existed BEFORE WebKit auto-selects), we have
  // to listen on the DOCUMENT at the CAPTURE phase — React's synthetic
  // event on the bubble div fires during bubbling, which is AFTER the
  // default action has already mutated the selection. Capture-phase
  // listeners fire before any default action.
  //
  // We compare the capture-phase selection against the contextmenu-phase
  // selection:
  //   - equal  → user had nothing pre-selected; the non-empty value is
  //              purely WebKit noise → fall back to `message.content`.
  //   - differ → user did pre-select; the contextmenu value is what they
  //              want (WebKit may have extended the range, which is fine).
  //
  // The capture listener is bound for the lifetime of the bubble; the
  // cost is one selection-read per mousedown, which is negligible.
  const selectionAtMousedownRef = useRef<string>("");
  useEffect(() => {
    const onDocMouseDownCapture = (e: MouseEvent) => {
      // Right button only — left clicks should not interfere with
      // in-progress text drag-selections the user is still making.
      if (e.button !== 2) return;
      selectionAtMousedownRef.current = snapshotSelection();
    };
    document.addEventListener("mousedown", onDocMouseDownCapture, true);
    return () => {
      document.removeEventListener("mousedown", onDocMouseDownCapture, true);
    };
  }, []);

  if (message.type === "user") {
    // A PEER agent's turn (an `intent` / `intent_response` row, design 27
    // §5.4.5) — the request in the responder's session and the answer routed
    // back into the initiator's. The row's role is `user` because that is how
    // every inbound turn is written, so the branch below would paint it on the
    // initiator's side under the initiator's name: a peer agent's answer read
    // as the human's own message. Attribution is a display fact, so it is
    // settled here, without touching the stored row: the sender's bubble, on
    // the LEFT, the side every agent gets on this surface.
    const peer = peerSpeakerId(
      message,
      speakerKind === "agent" ? senderAgentId : null,
    );
    if (peer) return <PeerAgentBubble message={message} agentId={peer} />;
    return (
      <>
        <div className="flex items-start justify-end gap-2" onContextMenu={onContextMenu}>
          <div className="min-w-0 flex-1 flex flex-col items-end">
            {liveUserName && (
              <span className="mt-[2px] text-xs text-text-tertiary ">{liveUserName}</span>
            )}
            {/* Plan D3: these words are voiced as somebody else — say so, on its
                own line above the bubble. It sits beside the name rather than
                replacing it because both facts matter: a person typed this, and
                the run still reads as the party whose task it is. Nothing renders
                for an ordinary turn. */}
            <SpeakerBadge
              speaker={message.speaker}
              className="mt-[2px] text-xs text-text-tertiary"
            />
            {message.content && (
              // Timestamp rendered as a sibling BELOW the bubble
              // (not absolutely positioned above) so it can never
              // collide with the username row. Hover behaviour is
              // preserved: the timestamp reveals with an opacity
              // fade when the wrapper is hovered. The bubble and
              // timestamp share a column with `max-w-[85%]`, anchored
              // by `bubbleMetaAnchor("own")`: the human's own meta
              // block hugs the bubble's RIGHT edge, the side the bubble
              // itself is on. It used to be `items-start`, which put
              // this side's timestamp under the bubble's left edge —
              // near the row's middle for a short message, far left for
              // a long one (the reported "sometimes middle, sometimes
              // left" drift).
              <div
                className={`group mt-[6px] max-w-[85%] flex flex-col ${bubbleMetaAnchor("own")}`}
              >
                {/* The skin follows the SPEAKER, not the side: an Agent's
                    words get the agent bubble (`speakerBubble.ts`), because
                    the markdown shell paints its own near-black prose color
                    and would win over the accent bubble's white text — the
                    "user bubble turned black" defect. The side and the tail
                    corner do NOT change: this is still the session's
                    initiator. */}
                <div
                  className={`w-full ${bubbleShapeClass("own")} ${speakerBubbleClass(speaker)} px-4 py-2.5 select-text break-words`}
                  style={fontSizeStyle}
                >
                  {/* Human text renders in full — no height cap, no inner
                      scroller. Same as the agent bubble and the other two
                      chat surfaces (`AgentChatView`, `GroupChatPanel`): a
                      capped box put a second, native scrollbar inside the
                      list's own overlay thumb. */}
                  {message.display ? (
                    /* An agent-origin turn (design 27 §5.4.5): `content` is the
                       machine envelope the model reads, and the Runtime's display
                       projection beside it is the same turn written for a person.
                       The envelope stays folded one click away — it is the only
                       text carrying the reply coordinates.

                       This overrides the speaker rule on purpose: a person's own
                       words are literal text (`speakerRendersMarkdown`), but this
                       row was written by an AGENT, so it is speech. */
                    <IntentDisplayBody
                      display={message.display}
                      envelope={message.content}
                      fontSize={fontSizeStyle}
                    />
                  ) : asAgentSpeech ? (
                    /* Agent speech: the shared markdown shell every chat
                       surface renders speech through (`ChatMarkdown`), so the
                       brief reads the same here as it does in the group panel
                       and the 1:1 thread. */
                    <ChatMarkdown content={message.content} style={fontSizeStyle} />
                  ) : (
                    <div className="whitespace-pre-wrap break-words">
                      {message.content}
                    </div>
                  )}
                </div>
                {(message.timestamp || readableBody) && (
                  <div className="mt-1 flex items-center gap-1.5">
                    {/* Copy + resend, revealed with the timestamp. Resend is
                        the right-click action itself — one handler, two
                        entry points. */}
                    <BubbleMetaActions
                      copyText={readableBody}
                      onResend={message.content ? handleResend : undefined}
                    />
                    {message.timestamp && (
                      <span className="text-10 text-text-tertiary  opacity-0 transition-opacity group-hover:opacity-100">
                        {formatBubbleTime(message.timestamp)}
                      </span>
                    )}
                  </div>
                )}
              </div>
            )}
          </div>
          {senderAgent ? (
            // An Agent initiator is drawn with the agent avatar, not the
            // person's: `avatarUrl` here is a package-relative path that only
            // `AgentAvatar` knows how to resolve (through the avatar-file
            // endpoint, keyed by instance id + version).
            <AgentAvatar
              agentId={senderAgent}
              displayName={liveUserName}
              avatarUrl={liveUserAvatarUrl ?? null}
              version={senderAgentVersion}
              builtinAvatarId={liveUserBuiltinAvatarId ?? null}
              size={40}
              className="shrink-0 mt-1"
            />
          ) : (
            <UserAvatar
              displayName={liveUserName}
              avatarUrl={liveUserAvatarUrl ?? null}
              // Pass the tri-state through untouched: `null` means "this other
              // person has no builtin avatar"; coalescing it to `undefined` here
              // would fall back to the *viewer's* profile icon on their bubble
              // (regression t-9764c5fa, ADR-076 §决策 4).
              builtinAvatarId={liveUserBuiltinAvatarId}
              size={40}
              className="shrink-0 mt-1"
            />
          )}
        </div>
        <ContextMenu
          isOpen={menu.isOpen}
          menuProps={menu.menuProps}
          items={items}
          payload={undefined}
          selectionAtOpen={menu.selectionAtOpen}
          onClose={menu.close}
          compact
        />
      </>
    );
  }

  if (message.type === "assistant") {
    if (!displayContent) return null;
    return (
      <>
        <div className="min-w-0 flex flex-col ml-12" onContextMenu={onContextMenu}>
          {/* Hover-revealed timestamp. `relative` is on the bubble
             div itself so `absolute right-0` anchors to the bubble's
             own right edge (right edge faces screen center for a
             left-aligned bubble). */}
          <div
            className={`relative group max-w-[var(--content-max-width)] ${bubbleShapeClass("peer")} bg-chat-bubble px-4 py-2.5  select-text break-words`}
            style={fontSizeStyle}
          >
            {message.timestamp && (
              <span className="pointer-events-none absolute right-0 -top-5 whitespace-nowrap text-10 text-text-tertiary  opacity-0 transition-opacity group-hover:opacity-100">
                {formatBubbleTime(message.timestamp)}
              </span>
            )}
            <div className={CHAT_MARKDOWN_SHELL_CLASS} style={fontSizeStyle}>
              <StreamMarkdown content={displayContent} />
            </div>
          </div>
          {/* The archived stretch's conclusion bubble, with its drill-down
              folded underneath. `brief=""`: the pair IS the two bubbles, so the
              card only has to name the branch and open the evidence. */}
          {message.branchId ? (
            <BranchCard
              id={message.branchId}
              brief=""
              kind="archive"
              quality="structured"
              at={new Date(message.timestamp).toISOString()}
              coords={branchCoords}
            />
          ) : null}
        </div>
        <ContextMenu
          isOpen={menu.isOpen}
          menuProps={menu.menuProps}
          items={items}
          payload={undefined}
          selectionAtOpen={menu.selectionAtOpen}
          onClose={menu.close}
          compact
        />
      </>
    );
  }

  if (message.type === "thought") {
    return (
      <>
        <div className="min-w-0 flex flex-col ml-12" onContextMenu={onContextMenu}>
          <div className={`max-w-[var(--content-max-width)] ${bubbleShapeClass("peer")} bg-chat-bubble px-4 py-2.5  select-text break-words`} style={fontSizeStyle}>
            <ThinkBlock
              content={message.content}
              startTime={message.startTime}
              endTime={message.endTime}
            />
          </div>
        </div>
        <ContextMenu
          isOpen={menu.isOpen}
          menuProps={menu.menuProps}
          items={items}
          payload={undefined}
          selectionAtOpen={menu.selectionAtOpen}
          onClose={menu.close}
          compact
        />
      </>
    );
  }

  if (message.type === "error") {
    return (
      <>
        <div className="min-w-0 flex flex-col ml-12" onContextMenu={onContextMenu}>
          <div className={`max-w-[var(--content-max-width)] ${bubbleShapeClass("peer")} bg-chat-bubble px-4 py-2.5  select-text break-words overflow-hidden`} style={fontSizeStyle}>
            <div className="flex items-start gap-2 min-w-0">
              <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-warning" />
              <div className="min-w-0 flex-1">
                <div className="whitespace-pre-wrap break-words">{message.content}</div>
                {message.errorDetail && (
                  <details className="mt-2">
                    <summary className="cursor-pointer text-xs text-text-tertiary hover:text-zinc-300  dark:hover:text-zinc-400 select-none">
                      Details
                    </summary>
                    <pre className="mt-1 max-h-40 overflow-auto rounded bg-black/5 dark:bg-white/5 p-2 text-xs text-text-tertiary  whitespace-pre-wrap break-all">
                      {message.errorDetail}
                    </pre>
                  </details>
                )}
              </div>
            </div>
          </div>
        </div>
        <ContextMenu
          isOpen={menu.isOpen}
          menuProps={menu.menuProps}
          items={items}
          payload={undefined}
          selectionAtOpen={menu.selectionAtOpen}
          onClose={menu.close}
          compact
        />
      </>
    );
  }

  if (message.type === "system") {
    const meta = message.metadata;
    const metaType = meta?.type as string | undefined;

    // Generic centered, width-bounded notice bubble. Shared by the `!meta`
    // branch and the unknown-metaType fallback below. Without a max-width and
    // word-breaking, a long system text (e.g. the model-degradation notice)
    // fills the whole panel and overflows it; `--content-max-width` is the
    // same reading-column token every other centered transcript notice uses.
    const renderSystemNotice = () => (
      <>
        <div className="flex justify-center" onContextMenu={onContextMenu}>
          <div className="max-w-[var(--content-max-width)] break-words rounded bg-chat-bubble px-3 py-1 text-xs text-text-tertiary select-text">
            {message.content}
          </div>
        </div>
        <ContextMenu
          isOpen={menu.isOpen}
          menuProps={menu.menuProps}
          items={items}
          payload={undefined}
          selectionAtOpen={menu.selectionAtOpen}
          onClose={menu.close}
          compact
        />
      </>
    );

    // ADR-046 §2.5: 5 attachment-type system entries. Each renders a
    // single `AttachmentChipRow` chip. The raw metadata from the JSONL
    // entry is reconstructed into the `AttachedItem` discriminated union.
    if (!meta) {
      return renderSystemNotice();
    }

    // ADR-126: shell-job completion — folded card, not a raw system dump.
    if (metaType === "shell_job_completed") {
      const props = shellJobCompletedFromMeta(meta, message.content ?? "");
      return (
        <>
          <div onContextMenu={onContextMenu}>
            <ShellJobCompletedCard {...props} />
          </div>
          <ContextMenu
            isOpen={menu.isOpen}
            menuProps={menu.menuProps}
            items={items}
            payload={undefined}
            selectionAtOpen={menu.selectionAtOpen}
            onClose={menu.close}
            compact
          />
        </>
      );
    }

    // Subagent job completion — the same folded card treatment as the shell
    // jobs above. Without this branch the notice (a full result, up to 32 KB)
    // fell through to the centered system notice below and painted as one
    // giant bubble.
    if (metaType === "subagent_completed") {
      return (
        <>
          <div onContextMenu={onContextMenu}>
            <SubagentCompletedCard
              {...subagentCompletedCardProps(meta, message.content ?? "")}
            />
          </div>
          <ContextMenu
            isOpen={menu.isOpen}
            menuProps={menu.menuProps}
            items={items}
            payload={undefined}
            selectionAtOpen={menu.selectionAtOpen}
            onClose={menu.close}
            compact
          />
        </>
      );
    }

    if (metaType === "file_upload") {
      return (
        <>
          <div className="flex justify-center" onContextMenu={onContextMenu}>
            <AttachmentChipRow
              item={{
                type: "file_upload",
                documentId: (meta.document_id as string) ?? "",
                filename: (meta.filename as string) ?? "",
                format: (meta.format as string) ?? "",
                sizeBytes: (meta.size_bytes as number) ?? 0,
              }}
              compact
              onRemove={handleChipRemove}
              pending={!!message._isOptimistic}
            />
          </div>
          <ContextMenu
            isOpen={menu.isOpen}
            menuProps={menu.menuProps}
            items={items}
            payload={undefined}
            selectionAtOpen={menu.selectionAtOpen}
            onClose={menu.close}
            compact
          />
        </>
      );
    }

    if (metaType === "image_upload") {
      // Need the selected agent ID for the blob fetch. Use the global
      // store rather than threading a prop through every bubble.
      const selectedAgentId = useAgentStore.getState().selectedAgentId;
      return (
        <>
          <div className="flex justify-center" onContextMenu={onContextMenu}>
            <AttachmentChipRow
              item={{
                type: "image_upload",
                documentId: (meta.document_id as string) ?? "",
                filename: (meta.filename as string) ?? "",
                format: (meta.format as string) ?? "",
                sizeBytes: (meta.size_bytes as number) ?? 0,
                width: typeof meta.width === "number" ? meta.width : undefined,
                height: typeof meta.height === "number" ? meta.height : undefined,
              }}
              agentId={selectedAgentId}
              compact
              onRemove={handleChipRemove}
              pending={!!message._isOptimistic}
            />
          </div>
          <ContextMenu
            isOpen={menu.isOpen}
            menuProps={menu.menuProps}
            items={items}
            payload={undefined}
            selectionAtOpen={menu.selectionAtOpen}
            onClose={menu.close}
            compact
          />
        </>
      );
    }

    if (metaType === "attached_file") {
      return (
        <>
          <div className="flex justify-center" onContextMenu={onContextMenu}>
            <AttachmentChipRow
              item={{
                type: "attached_file",
                absPath: (meta.abs_path as string) ?? "",
                name: (meta.name as string) ?? (meta.abs_path as string) ?? "",
              }}
              compact
              onChipClick={handleChipClick}
              onRemove={handleChipRemove}
              pending={!!message._isOptimistic}
            />
          </div>
          <ContextMenu
            isOpen={menu.isOpen}
            menuProps={menu.menuProps}
            items={items}
            payload={undefined}
            selectionAtOpen={menu.selectionAtOpen}
            onClose={menu.close}
            compact
          />
        </>
      );
    }

    if (metaType === "attached_selection") {
      return (
        <>
          <div className="flex justify-center" onContextMenu={onContextMenu}>
            <AttachmentChipRow
              item={{
                type: "attached_selection",
                absPath: (meta.abs_path as string) ?? "",
                name: (meta.name as string) ?? (meta.abs_path as string) ?? "",
                startLine: (meta.start_line as number) ?? 1,
                endLine: (meta.end_line as number) ?? 1,
              }}
              compact
              onChipClick={handleChipClick}
              onRemove={handleChipRemove}
              pending={!!message._isOptimistic}
            />
          </div>
          <ContextMenu
            isOpen={menu.isOpen}
            menuProps={menu.menuProps}
            items={items}
            payload={undefined}
            selectionAtOpen={menu.selectionAtOpen}
            onClose={menu.close}
            compact
          />
        </>
      );
    }

    if (metaType === "attached_folder") {
      return (
        <>
          <div className="flex justify-center" onContextMenu={onContextMenu}>
            <AttachmentChipRow
              item={{
                type: "attached_folder",
                absPath: (meta.abs_path as string) ?? "",
                name: (meta.name as string) ?? (meta.abs_path as string) ?? "",
              }}
              compact
              onChipClick={handleChipClick}
              onRemove={handleChipRemove}
              pending={!!message._isOptimistic}
            />
          </div>
          <ContextMenu
            isOpen={menu.isOpen}
            menuProps={menu.menuProps}
            items={items}
            payload={undefined}
            selectionAtOpen={menu.selectionAtOpen}
            onClose={menu.close}
            compact
          />
        </>
      );
    }

    // Fallback: generic system message (non-attachment system entries
    // like session notifications, etc.).
    return renderSystemNotice();
  }

  if (message.type === "compaction") {
    return (
      <>
        <div className="ml-12" onContextMenu={onContextMenu}>
          <CompactionCard
            summary={message.content}
            meta={message.compactionMeta}
            timestampMs={message.timestamp}
          />
        </div>
        <ContextMenu
          isOpen={menu.isOpen}
          menuProps={menu.menuProps}
          items={items}
          payload={undefined}
          selectionAtOpen={menu.selectionAtOpen}
          onClose={menu.close}
          compact
        />
      </>
    );
  }

  if (message.type === "tool_call") {
    return (
      <div className="flex justify-start">
        <div className="flex w-full items-center gap-2 rounded-md border border-border-outer bg-surface-subtle px-3 py-1.5 text-left text-xs text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10  dark:hover:bg-[var(--color-accent)]/15">
          <button
            className="flex flex-1 items-start gap-2 min-w-0"
            onClick={() => setExpanded(!expanded)}
          >
            <Wrench className="mt-0.5 h-3 w-3 shrink-0" />
            <span className="font-medium">{message.toolName}</span>
            <span className="min-w-0 break-all text-text-tertiary ">{message.content}</span>
            {expanded ? <ChevronDown className="ml-auto h-3 w-3 shrink-0" /> : <ChevronRight className="ml-auto h-3 w-3 shrink-0" />}
          </button>
        </div>
      </div>
    );
  }

  if (message.type === "tool_result") {
    return (
      <>
        <div className="flex justify-start" onContextMenu={onContextMenu}>
          <button
            className="flex w-full items-center gap-2 rounded-md border border-border-outer bg-surface-subtle px-3 py-1.5 text-left text-xs text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10  dark:hover:bg-[var(--color-accent)]/15"
            onClick={() => setExpanded(!expanded)}
          >
            <Wrench className="h-3 w-3 shrink-0" />
            <span className="font-medium">{message.toolName}</span>
            <span className="text-text-tertiary ">→ Result</span>
            <span className="ml-auto text-10 text-text-tertiary ">Click to view</span>
            {expanded ? <ChevronDown className="ml-2 h-3 w-3 shrink-0" /> : <ChevronRight className="ml-2 h-3 w-3 shrink-0" />}
          </button>
          {expanded && (
            <pre className="mt-1 max-w-full overflow-x-auto rounded-md bg-surface-subtle p-3 text-xs text-text-secondary  select-text">
              {message.content}
            </pre>
          )}
        </div>
        <ContextMenu
          isOpen={menu.isOpen}
          menuProps={menu.menuProps}
          items={items}
          payload={undefined}
          selectionAtOpen={menu.selectionAtOpen}
          onClose={menu.close}
          compact
        />
      </>
    );
  }

  return null;
}, (prev, next) => {
  // Convergent model: message objects are frozen records from HTTP.
  // Reference equality is sufficient.
  //
  // The `liveUser*` / `speaker*` props are compared explicitly because this
  // comparator is a whitelist: a prop left out is a prop that cannot
  // re-render the bubble. Dropping `speakerKind` here would freeze an
  // initiator-side row at whatever skin the first render picked — the
  // agent/person resolution arrives asynchronously (the agent registry and
  // the account directory both load after mount), so that is not a corner
  // case, it is the normal arrival order.
  return prev.message === next.message
    && prev.liveUserName === next.liveUserName
    && prev.liveUserAvatarUrl === next.liveUserAvatarUrl
    && prev.liveUserBuiltinAvatarId === next.liveUserBuiltinAvatarId
    && prev.speakerKind === next.speakerKind
    && prev.senderAgentId === next.senderAgentId
    && prev.senderAgentVersion === next.senderAgentVersion;
});

export { MessageBubble };