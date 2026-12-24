/**
 * MiniChatCard — one chat, one screen, no scrolling (design §4, §12, §13).
 *
 * Three bands, the same three the fullscreen surface has:
 *
 *   header    avatar (double-click → fullscreen) + name / role + the session
 *             title + the shared session dropdown
 *   body      the newest messages, filled to the card's available height and
 *             CLIPPED at the top (`overflow-hidden`, bottom-aligned) — no
 *             scrollbar, no pager; the fullscreen surface is the only way to
 *             read the rest (design §12.1)
 *   foot      a scaled-down twin of the composer
 *
 * What this card deliberately is NOT: a second store, a second cache, or a
 * second transcript renderer. Everything it says comes from
 * `useChatConversation` — the same middleware the fullscreen surfaces bind — and
 * the SHARED model on top of it (`lib/chatConversation`). The card's only
 * decision is how much of that one conversation fits on a card; it derives no
 * text, no order, no author and no status of its own.
 *
 * Resource ceiling (design §12.2): at most 30 messages in the DOM
 * (`MAX_BUBBLES`), no listener per message (the card is one click
 * target), no scroll measurement, and `content-visibility: auto` so offscreen
 * cards are not laid out at all.
 */
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  ChevronDown,
  Check,
  Clock,
  Loader2,
  Plus,
  Send,
  TriangleAlert,
  Users,
} from "lucide-react";
import { AgentAvatar } from "../../common/AgentAvatar";
import { UserAvatar } from "../../common/UserAvatar";
import { Tooltip } from "../../common/Tooltip";
import { useTranslation } from "../../../i18n/useTranslation";
import { cn } from "../../../lib/utils";
import {
  composerPlusButton,
  composerSendButton,
  listRowHover,
  toolbarIconButton,
} from "../../../lib/ui-styles";
import { isProcessing } from "../../../lib/types";
import {
  useChatSessionStore,
  type ChatMessageRow,
} from "../../../stores/chatSessionStore";
import { useChatStore } from "../../../stores/chatStore";
import { agentReachable, useAgentStore } from "../../../stores/agentStore";
import { useAuthStore } from "../../../stores/authStore";
import { useUserProfileStore } from "../../../stores/userProfileStore";
import {
  resolveInitiatorIdentity,
  useUserDirectory,
  type InitiatorAgent,
} from "../../../lib/sessionInitiator";
import { agentActivity, statusKey } from "../../../lib/agentActivity";
import { bubbleShapeClass } from "../bubbleShape";
import { SessionListDropdown } from "../SessionTabBar";
import { newestRoundRow, type ConversationMessage } from "../../../lib/chatConversation";
import {
  useChatConversation,
  useExecConversation,
} from "../../../hooks/useChatConversation";
import type { ChatWorkspaceEntry } from "./useChatWorkspaceEntries";

/** The bubble's own text class — also what the measurement probe wears, so the
 *  line height it reads is the one the bubbles render at. */
const BUBBLE_TEXT_CN = "text-11 leading-[1.45]";
/** How many bubbles may reach the DOM at all (design §12.2). A memory
 *  ceiling, not a display rule: the clip decides what is visible. */
const MAX_BUBBLES = 30;
/** The group avatar's column: a 20px face. */
const AVATAR_SIZE = 20;

export function MiniChatCard({
  entry,
  onOpen,
}: {
  entry: ChatWorkspaceEntry;
  /** Leave the grid — the card was clicked, or its dropdown asked for a
   *  session only the fullscreen surface can draw. */
  onOpen: (entry: ChatWorkspaceEntry) => void;
}) {
  const { t } = useTranslation();
  const chatSessionId = entry.chatSessionId;

  // A card is the FULLSCREEN, scaled down — so its foreground is the same
  // foreground, and it draws whichever of the pair's two session kinds is in
  // front:
  //
  //   the pinned Chat tab   -> the chat window (`useChatConversation`)
  //   an execution session  -> that session's own log (`useExecConversation`)
  //
  // Both are the shared model; only the SOURCE differs. Scoping the chat window
  // by an execution session was the mistake that cost three rounds of this
  // ticket: an execution session's log is not in a chat window at all, so the
  // card went blank (or, before that, ignored the pick entirely), and the fix
  // looked like "leave the grid" — which is not a session switch.
  const pairCard = entry.kind === "agent";
  // The foreground the fullscreen strip has in front. One store field, so the
  // card and the fullscreen cannot disagree about which session is showing, and
  // a pick on the card moves both.
  const foreground = useChatStore((s) =>
    pairCard ? (s.agentStates[entry.id]?.activeSessionId ?? null) : null,
  );
  // `mode` is the OTHER half of "what is in front": the Chat tab is a MODE, not
  // a session id, so `activeSessionId` alone keeps pointing at the last
  // execution session while the fullscreen is showing Chat. Reading it here is
  // what makes the two surfaces agree again — picking Chat in the fullscreen
  // moves the card too, without either of them writing the other's state.
  const mode = useChatSessionStore((s) =>
    pairCard ? s.byAgent[entry.id]?.mode : undefined,
  );
  const execTab =
    pairCard && mode !== "chat" && !!foreground && foreground !== chatSessionId;
  const {
    scopedRows: rows,
    messages: chatMessages,
    askRow,
    latest: newestEntry,
  } = useChatConversation(
    chatSessionId,
    // ONE source, two scopes. On the Chat tab it is the chat's own conversation
    // (`scope: false`, the whole log); on an exec tab it is that chat SCOPED to
    // the session the card is drawing — which is where the human's question
    // lives. The execution log has no user row at all (one session's 52 rows
    // were thoughts and tool calls), so a card reading only the exec log showed
    // the work and dropped the question that started it. A group's log is the
    // conversation itself (several members, one session each), so only a pair
    // card is ever scoped.
    execTab ? foreground : null,
    pairCard && execTab,
  );
  // The exec log is the FALLBACK, not the source: a session started from the
  // execution surface wrote no chat rows, and then its thoughts and tool calls
  // are all there is to say.
  const exec = useExecConversation(pairCard ? entry.id : null, execTab ? foreground : null);

  const messages = execTab && chatMessages.length === 0 ? exec.messages : chatMessages;
  const runSaid = messages.some((m) => m.kind === "run");
  const switchTo = (sessionId: string) => {
    // The fullscreen's own activation path (mode + tab + foreground + backend
    // open + history load) and nothing else: the card stays in the grid, and the
    // fullscreen finds the same session in front when it is opened.
    useChatSessionStore.getState().setMode(entry.id, "exec");
    void useChatStore.getState().openSession(entry.id, sessionId);
  };
  /** Back to the pinned Chat tab — the same `mode` flip the fullscreen's chat
   *  tab makes. Without this row the card's list of execution sessions was a
   *  one-way door. */
  const switchToChat = () => useChatSessionStore.getState().setMode(entry.id, "chat");
  // The header's second line names the session the card is DRAWING: the exec
  // session in front when one is, the agent's latest session on the pinned Chat
  // tab (the same thing its sidebar row says).
  //
  // `live ?? snapshot`, in that order — the order the tab strip and that row
  // use. The card read `agents[id].sessionTitle` alone, which is a snapshot
  // `fetchSessions` took ONCE, while a session gets its title after its first
  // exchange and is never re-pushed: the line sat on an old name (or on
  // "Untitled") while the tab right next to it showed the new one.
  const sessions = useAgentStore((s) => s.agents[entry.id]?.sessions);
  const liveTitles = useChatStore((s) => s.agentStates[entry.id]?.sessionStates);
  const namedSessionId = execTab ? foreground : (sessions?.[0]?.session_id ?? null);
  const sessionLabel =
    (namedSessionId ? liveTitles?.[namedSessionId]?.title?.trim() : "") ||
    (namedSessionId
      ? sessions?.find((x) => x.session_id === namedSessionId)?.title?.trim()
      : "") ||
    entry.sessionTitle?.trim() ||
    "";

  // Mount the session READ-ONLY: the same store calls the fullscreen surface
  // makes (`openAgent` resolves the pair's Chat session, `openGroup` registers
  // the window for the doorbell), never a parallel fetch of our own.
  //
  // A re-entry READ on every mount (design 27 §5.1, same as the block store's
  // `ensure`): `openAgent` returns early once the pair is resolved and
  // `openGroup` once the window exists, so without this a card shows whatever
  // the FIRST mount loaded — switch cards and the stale window comes back
  // verbatim, which is how a card ends up several exchanges behind forever.
  // The exec read below is agent-scoped, i.e. proxied through the node that
  // hosts the instance — so it waits for that node (`agentReachable`). As a
  // dependency it also re-fires the read the moment the node or the agent
  // comes up, which is what revives a card that mounted against a node that
  // was not running.
  const reachable = useAgentStore((s) => agentReachable(s, entry.id));

  useEffect(() => {
    if (execTab) {
      // Same call a fullscreen tab click makes: it loads the session's history
      // into `chatStore`. Idempotent and single-flight, so a mount storm (a
      // grid of cards) is one read per session.
      if (reachable) void useChatStore.getState().openSession(entry.id, foreground);
      return;
    }
    const store = useChatSessionStore.getState();
    if (entry.kind === "agent" && !store.byAgent[entry.id]?.resolved) {
      void store.openAgent(entry.id); // resolves AND reads
      return;
    }
    if (entry.kind !== "agent" && !store.windows[entry.id]) {
      void store.openGroup(entry.id); // registers AND reads
      return;
    }
    if (chatSessionId) void store.refresh(chatSessionId, true);
  }, [entry.kind, entry.id, chatSessionId, execTab, foreground, reachable]);


  // The round the STATUS speaks for. `newestEntry` is the read the model picked
  // (a hole is not evidence); this row is only the session it speaks about.
  //
  // ONLY on a pair card. A group's newest round is ONE member's execution
  // session, so its live status and its background jobs are that bot's, not the
  // group's — drawing them here put another session's "Running command" (and a
  // raw `Pending jobs ({{count}})` label) on a project chat that was not
  // running anything. A group card reports its rounds' outcomes and stops
  // there: the group itself has no session to have a status about.
  const newestRound = newestRoundRow(rows);
  // Both halves of the status address. The session depends on the tab (the
  // foreground on an exec tab, the newest round's on a Chat tab), but the
  // INSTANCE of a pair card is the entry's own agent — `foreground` above is
  // read from `agentStates[entry.id]`, so the two keys are one namespace.
  // Taking the instance from the round row's meta was a second, lazier way to
  // address the same fact, and it failed whenever that row was absent: a
  // session started from the execution surface writes no chat rows, and a
  // round still running may not be stamped yet — the card then read "Explored"
  // while its exec steps streamed past it.
  const runStatus = useChatStore((s) => {
    if (!pairCard) return null;
    const execSessionId = execTab ? foreground : newestRound?.meta?.agent_session_id;
    if (!execSessionId) return null;
    return (
      s.agentStates?.[entry.id]?.sessionStates?.[execSessionId]?.sessionStatus ?? null
    );
  });
  // ADR-126: background jobs still running after the turn ended. The same
  // session record the fullscreen's "Pending jobs" strip reads, so the two
  // surfaces cannot disagree about whether the work is still going.
  const pendingJobs = useChatStore((s) => {
    if (!pairCard) return 0;
    const execSessionId = execTab ? foreground : newestRound?.meta?.agent_session_id;
    if (!execSessionId) return 0;
    return (
      s.agentStates?.[entry.id]?.sessionStates?.[execSessionId]
        ?.backgroundShellJobs?.length ?? 0
    );
  });
  // A round parked on a card is waiting for the HUMAN, not running — the same
  // distinction the fullscreen header draws.
  const parked = newestEntry?.status === "pending" && !!newestEntry.projection?.card;
  const outcomeStatus = !newestEntry
    ? "unknown"
    : newestEntry.status === "pending"
      ? parked
        ? "waiting"
        : "in_progress"
      : newestEntry.status === "ok"
        ? (newestEntry.projection?.status ?? "unknown")
        : "unknown";
  const live =
    outcomeStatus === "in_progress" || isProcessing(runStatus) || pendingJobs > 0;
  // Four kinds of evidence, in that order of authority:
  //   1. the session says what it is doing right now (the most useful word);
  //   2. a background job is still running (ADR-126). The round IS over, so the
  //      read says "done" — but "done" under a card whose command is still
  //      running is a lie the fullscreen never tells;
  //   3. the round's own outcome — `unknown` (a rebuilt round) still means the
  //      run is over, and the card says so rather than falling silent;
  //   4. nothing: no read and no session state is not evidence of anything.
  const statusWord = useMemo(() => {
    if (isProcessing(runStatus)) return agentActivity(runStatus, t).text;
    if (pendingJobs > 0) return t("pendingJobs.title", { count: pendingJobs });
    if (runStatus?.status === "idle") return t("chatWorkspace.idle");
    if (outcomeStatus === "unknown") {
      return newestEntry ? t("chatWorkspace.explored") : "";
    }
    return t(statusKey(outcomeStatus));
  }, [runStatus, pendingJobs, outcomeStatus, newestEntry, t]);

  const [listOpen, setListOpen] = useState(false);
  const [draft, setDraft] = useState("");
  // Send through the SAME store action the fullscreen composer uses: one writer,
  // one claim, one re-read. The card adds no send path of its own — it just has
  // a smaller input.
  const sending = useChatSessionStore((s) =>
    chatSessionId ? !!s.sending[chatSessionId] : false,
  );
  const send = async () => {
    const text = draft.trim();
    if (!text || !chatSessionId || sending) return;
    setDraft("");
    const store = useChatSessionStore.getState();
    // A group takes the intent channel with no `@` (ADR-105: the group's own
    // default responder answers); a 1:1 takes the pair channel AND names the
    // execution session the card is showing.
    //
    // Naming it is not decoration: without an address the router treats a plain
    // message as new work and starts a FRESH execution session — measured on a
    // live card send, which put the round in a session created that second while
    // every round this conversation already had lives in another. The card then
    // drew both sessions' answers interleaved, which is exactly what "old and new
    // mixed together" looked like. `targetSession` is the 1:1 form of "continue
    // THIS one" (ADR-106 D6 level 2).
    // The session the visible conversation is running in: the newest round's,
    // which is what the reader is looking at. `targetSession` is the 1:1 form of
    // "continue THIS one" (ADR-106 D6 level 2).
    // Continue what is IN FRONT: the execution session on display, or (on the
    // Chat tab, which has no execution session of its own) the newest round's.
    const continuing = execTab
      ? (foreground ?? undefined)
      : (newestRound?.meta?.agent_session_id ?? undefined);
    const ok =
      entry.kind === "group"
        ? await store.sendGroupText(chatSessionId, text, [])
        : await store.sendText(
            chatSessionId,
            text,
            undefined,
            undefined,
            undefined,
            continuing ? { targetSession: continuing } : undefined,
          );
    // Nothing was delivered: give the words back rather than eating them.
    if (!ok) setDraft(text);
  };

  return (
    <article
      data-testid="mini-chat-card"
      data-entry-id={entry.id}
      onClick={() => onOpen(entry)}
      onKeyDown={(e) => {
        if (e.key === "Enter") onOpen(entry);
      }}
      role="button"
      tabIndex={0}
      aria-label={entry.name}
      className={cn(
        // NESTED_PANEL_CN's geometry (14px + hairline) SPELLED OUT: that shell
        // carries `overflow-hidden`, which would clip the header's session
        // dropdown — a popover that has to escape the card. Clipping belongs to
        // the message body alone, which keeps its own `overflow-hidden`.
        "flex h-full min-w-0 cursor-pointer flex-col rounded-[14px] transition-colors",
        "border",
        // A working card wears its state on the FRAME, not only on the 10px
        // foot line: an accent hairline while the round runs, the resting
        // divider otherwise. The grid is read at a glance, and grey-on-grey
        // running/idle was invisible there.
        live
          ? "border-[var(--color-accent)]/50"
          : "border-border-divider hover:border-border-strong",
        "bg-right-panel text-text",
        // Offscreen cards skip layout and paint entirely (design §7.5).
        "[content-visibility:auto] [contain-intrinsic-size:auto_320px_240px]",
      )}
    >
      {/* ── Band 1: header ───────────────────────────────────────────── */}
      <header className="relative flex shrink-0 items-center gap-1.5 px-2 py-1.5">
        {entry.kind === "agent" ? (
          <AgentAvatar
            agentId={entry.id}
            displayName={entry.name}
            avatarUrl={entry.avatar}
            version={entry.version}
            builtinAvatarId={entry.builtinAvatar}
            size={20}
            className="shrink-0"
          />
        ) : (
          <span className="flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-panel-inset text-text-secondary">
            <Users className="h-3 w-3" aria-hidden />
          </span>
        )}
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-baseline gap-1.5">
            <span className="truncate text-11 font-semibold">{entry.name}</span>
            {entry.role ? (
              <span className="truncate text-10 text-text-tertiary">{entry.role}</span>
            ) : null}
          </div>
          {/* A group has no execution session to name: its second line is the
              conversation, so printing "No session yet" under it states a
              missing thing that is not missing. */}
          {entry.kind === "agent" ? (
            <div data-testid="mini-card-session-title" className="truncate text-10 text-text-tertiary">
              {sessionLabel || t("chatWorkspace.untitledSession")}
            </div>
          ) : null}
        </div>
        {entry.kind === "agent" ? (
          <Tooltip content={t("chatWorkspace.switchSession")} variant="plain">
            <button
              type="button"
              aria-label={t("chatWorkspace.switchSession")}
              className={cn(
                "inline-flex h-5 w-5 shrink-0 items-center justify-center rounded text-text-tertiary",
                listOpen ? "bg-surface-hover text-[var(--color-accent)]" : listRowHover,
              )}
              onClick={(e) => {
                e.stopPropagation();
                setListOpen((v) => !v);
              }}
            >
              <ChevronDown className="h-3 w-3" aria-hidden />
            </button>
          </Tooltip>
        ) : null}
        {listOpen && entry.kind === "agent" ? (
          <div onClick={(e) => e.stopPropagation()}>
            <SessionListDropdown
              agentId={entry.id}
              activeSessionId={foreground ?? undefined}
              onClose={() => setListOpen(false)}
              // Picking a session moves the FOREGROUND — the card draws it, the
              // fullscreen draws it, and the grid stays put. `onPick` and not
              // `onOpened`: the latter was wired to "leave the grid", which made
              // a session switch look like a navigation.
              onPick={switchTo}
              chatTab={{
                label: t("navBar.chat"),
                active: !execTab,
                onPick: switchToChat,
              }}
            />
          </div>
        ) : null}
      </header>

      {/* ── Band 2: body (never scrolls) ─────────────────────────────── */}
      <MiniBody
        messages={messages}
        showAvatars={entry.kind === "group"}
        // An exec tab narrates ITS session: a run of thoughts and tool calls has
        // no sentence in it at all, and the line the fullscreen draws for those
        // rows is "Exploring… 31 steps". Same words here, or the card reads as
        // an empty conversation while the session is working.
        run={
          execTab
            ? // `runSaid` suppresses the line only when the run is OVER — the
              // body's folded run bubble already carries that answer. While the
              // session processes, the bubble narrates the PREVIOUS round and
              // the lamp is the only live signal the card has; gating it on
              // `runSaid` left a working card with an accent frame and no word.
              (live || !runSaid) && exec.steps > 0
              ? {
                  live,
                  waiting: false,
                  name: t("exploreBlock.step", { count: exec.steps }),
                  status: live
                    ? t("exploreBlock.exploring")
                    : t("exploreBlock.explored"),
                }
              : null
            : newestRound
              ? {
                  live,
                  // A round parked on a card waits for the HUMAN, not for the
                  // runtime — the lamp says so in the warning tone instead of
                  // resting grey.
                  waiting: !live && outcomeStatus === "waiting",
                  name: roundName(newestRound),
                  status: statusWord,
                }
              : null
        }
        hasDecision={execTab ? false : !!askRow}
        onHandleDecision={() => onOpen(entry)}
        empty={
          execTab && exec.phase !== "ready"
            ? {
                text:
                  exec.phase === "error"
                    ? t("messages.loadFailed")
                    : t("chatHistory.loading"),
                // The load is the only thing that was missing, so retrying is
                // re-running it — the same call the pick made, which until now
                // happened exactly once per (card, session) and left a failed
                // load on screen until the card remounted.
                onRetry:
                  exec.phase === "error" ? () => switchTo(foreground!) : undefined,
              }
            : undefined
        }
      />

      {/* ── Band 3: composer, scaled down ────────────────────────────── */}
      <footer className="shrink-0 px-2 py-1.5">
        <div className="flex items-center gap-1 rounded-full border border-chat-input-border bg-chat-input-top p-0.5">
          {/* The fullscreen composer's own two circles, same tokens: the pill's
              ends are what make it read as the same control scaled down, not a
              second composer with its own ideas. */}
          <button
            type="button"
            aria-label={t("plusMenu")}
            className={cn(toolbarIconButton, composerPlusButton)}
            onClick={(e) => {
              e.stopPropagation();
              // Attachments need the fullscreen composer's file surface; the
              // card's plus is the way there, not a second uploader.
              onOpen(entry);
            }}
          >
            <Plus size={16} />
          </button>
          <input
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            onClick={(e) => e.stopPropagation()}
            onKeyDown={(e) => {
              e.stopPropagation();
              if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                e.preventDefault();
                void send();
              }
            }}
            placeholder={t("chatWorkspace.composerHint", { name: entry.name })}
            aria-label={t("chatWorkspace.composerHint", { name: entry.name })}
            className="min-w-0 flex-1 bg-transparent px-1 text-11 text-text outline-none placeholder:text-text-tertiary"
          />
          <button
            type="button"
            aria-label={t("chatWorkspace.send")}
            disabled={sending || !draft.trim()}
            className={cn(toolbarIconButton, composerSendButton)}
            onClick={(e) => {
              e.stopPropagation();
              void send();
            }}
          >
            <Send size={16} />
          </button>
        </div>
      </footer>
    </article>
  );
}

/** The newest round's one-line name — the "latest step" the collapsed explore
 *  row reports (design §4: one step, never the step list). */
function roundName(row: ChatMessageRow): string {
  return row.meta?.round_name ?? row.meta?.assignment_brief ?? "";
}

/**
 * The body: the newest messages, drawn from the shared conversation model and
 * clipped by CSS.
 *
 * It used to ESTIMATE how many lines fit (characters per line, bubble padding,
 * a two-pass reconcile). The estimate was wrong in both directions and the
 * corrections it applied left the card with a band of empty space — above it
 * when the fill was bottom-anchored, below it when it was top-anchored. The
 * browser already knows how tall the text is, so there is exactly one measured
 * fact left here: does the content overflow its box?
 *
 *   overflowing → anchor the bottom, so the row that gets cut is the OLDEST one
 *                 and the newest reply is never hidden;
 *   fits        → start at the top, because a short card anchored to the bottom
 *                 is a card with a hole above it.
 */
function MiniBody({
  messages,
  showAvatars,
  run,
  hasDecision,
  onHandleDecision,
  empty,
}: {
  messages: ConversationMessage[];
  showAvatars: boolean;
  run: { live: boolean; waiting: boolean; name: string; status: string } | null;
  hasDecision: boolean;
  onHandleDecision: () => void;
  /** What an empty body MEANS, when the caller knows. Absent = "nothing said",
   *  which is the honest default and what a Chat tab with no exchange shows. */
  empty?: { text: string; onRetry?: () => void };
}) {
  const { t } = useTranslation();
  const speakerOf = useSpeakerLookup();
  const bodyRef = useRef<HTMLDivElement | null>(null);
  // How many bubbles may reach the DOM at all (design §12.2 memory ceiling).
  const shown =
    messages.length > MAX_BUBBLES ? messages.slice(-MAX_BUBBLES) : messages;
  // The fullscreen transcript's own rule, scaled down: a scroll container
  // pinned to its bottom. Long content scrolls (the oldest row goes out of
  // sight at the top, the newest reply is always in view); content that FITS
  // does not scroll at all, so it sits at the top with nothing to correct.
  // There is nothing to measure, and nothing to get wrong.
  useLayoutEffect(() => {
    const el = bodyRef.current;
    if (!el) return;
    const pin = () => {
      el.scrollTop = el.scrollHeight;
    };
    pin();
    // The content grows without the BUBBLE COUNT changing: a markdown body that
    // finishes rendering, a font that lands, a bubble whose text was a one-line
    // preview and then arrived in full. A count-keyed effect then left the
    // newest line half out of view (the "half a message until I refresh"
    // report), because the clip is `scrollTop` and nothing re-set it. The box
    // knows when it changed; measure it instead of guessing what moved.
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(pin);
    for (const child of Array.from(el.children)) observer.observe(child);
    return () => observer.disconnect();
  }, [shown.length, !!run, hasDecision, showAvatars]);

  return (
    <div
      ref={bodyRef}
      data-testid="mini-card-body"
      // `overflow-hidden` with a scrollTop write, not `overflow-auto`: the card
      // has no scrollbar and no scroll gesture (design §12.1), but it scrolls
      // programmatically exactly like the fullscreen surface does.
      //
      // The transcript's own surface (`bg-chat-body`), full-bleed, NOT the
      // card's panel colour: peer bubbles are drawn for that background, and
      // on the header's band they were barely distinguishable from it.
      className="flex min-h-0 flex-1 flex-col gap-1 overflow-hidden bg-chat-body px-2"
    >
      {shown.length === 0 && !run ? (
        <div className="py-2 text-center text-10 text-text-tertiary">
          {empty?.text ?? t("chatWorkspace.noMessages")}
          {empty?.onRetry ? (
            <button
              type="button"
              data-testid="mini-card-retry"
              className="ml-1 underline hover:text-text-secondary"
              onClick={(e) => {
                e.stopPropagation();
                empty.onRetry?.();
              }}
            >
              {t("common.retry")}
            </button>
          ) : null}
        </div>
      ) : null}
      {shown.map((m) => (
        <div
          key={m.key}
          className={cn(
            // `shrink-0`: a flex column compresses its children instead of
            // overflowing them, and a squeezed bubble has no clip to scroll to.
            "flex w-full shrink-0",
            m.own ? "justify-end" : "justify-start",
            showAvatars && "items-start",
          )}
        >
          {showAvatars && !m.own ? (
            <MiniAvatar who={speakerOf(m.from)} id={m.from} />
          ) : null}
          <div
            className={cn(
              // Same clamp as the fullscreen transcript's bubbles: the reader
              // sets a percentage, and a card that filled its width edge to
              // edge would be a second, disagreeing answer to that setting.
              "max-w-[var(--content-max-width)] whitespace-pre-wrap break-words px-1.5 py-1",
              m.own
                ? cn(bubbleShapeClass("own"), "bg-chat-user text-chat-user-text")
                : cn(bubbleShapeClass("peer"), "bg-chat-bubble text-text"),
              BUBBLE_TEXT_CN,
            )}
          >
            {m.text}
          </div>
          {showAvatars && m.own ? <MiniMeAvatar /> : null}
        </div>
      ))}
      {run ? (
        <ExploreLine
          live={run.live}
          waiting={run.waiting}
          name={run.name}
          status={run.status}
        />
      ) : null}
      {hasDecision ? <DecisionBlock onHandle={onHandleDecision} /> : null}
    </div>
  );
}

/** Collapsed forever: the card reports the run's state and newest step and
 *  never expands a run (design §4/§5). The lock says so instead of offering a
 *  dead chevron.
 *
 *  The line is the card's status LAMP, so the tone carries the state, not just
 *  the glyph: accent while the round runs, warning while it waits for a human,
 *  resting grey once it is over. Shape-only signalling (spinner vs check at
 *  10px) was indistinguishable in the grid. */
function ExploreLine({
  live,
  waiting,
  name,
  status,
}: {
  live: boolean;
  waiting: boolean;
  name: string;
  status: string;
}) {
  if (!live && !status && !name) return null;
  return (
    <div
      data-mini-pinned
      data-testid="mini-card-explore"
      className={cn(
        "flex shrink-0 items-center gap-1 px-0.5 text-10 transition-colors",
        live
          ? "text-[var(--color-accent)]"
          : waiting
            ? "text-warning"
            : "text-text-tertiary",
      )}
    >
      {live ? (
        <Loader2 className="h-2.5 w-2.5 shrink-0 animate-spin" aria-hidden />
      ) : waiting ? (
        <Clock className="h-2.5 w-2.5 shrink-0" aria-hidden />
      ) : status ? (
        <Check className="h-2.5 w-2.5 shrink-0" aria-hidden />
      ) : null}
      <span className="min-w-0 flex-1 truncate">
        {status}
        {status && name ? " · " : ""}
        {name}
      </span>
    </div>
  );
}

/**
 * The one block that must never be clipped (design §12.3): a pending decision,
 * pinned as the body's LAST child so top-clipping can never reach it.
 *
 * It hands the decision to the fullscreen surface instead of answering inline.
 * That is the design's own degradation rule — "卡内只显示「需要确认」摘要 + 一个
 * 「打开处理」按钮（跳全屏处理），不允许出现看得到但点不到的按钮" — and the only
 * shape that does not fork the answer path (`fetchCardAnswer` → `answerWithChoice`
 * → `sendText`) into a second surface, which this task leaves alone.
 */
function DecisionBlock({ onHandle }: { onHandle: () => void }) {
  const { t } = useTranslation();
  return (
    <div
      data-mini-pinned
      data-testid="mini-card-decision"
      className="flex shrink-0 items-center gap-1.5 rounded-md border border-chat-border bg-chat-title px-1.5 py-1"
    >
      <TriangleAlert className="h-3 w-3 shrink-0 text-warning" aria-hidden />
      <span className="min-w-0 flex-1 truncate text-10 text-text-secondary">
        {t("chatWorkspace.needsDecision")}
      </span>
      <button
        type="button"
        className="shrink-0 rounded border border-chat-border px-1.5 py-0.5 text-10 text-text hover:border-[var(--color-accent)] hover:text-[var(--color-accent)]"
        onClick={(e) => {
          e.stopPropagation();
          onHandle();
        }}
      >
        {t("chatWorkspace.handleDecision")}
      </button>
    </div>
  );
}
/** One participant id → the face and name to draw. Built once per card body and
 *  closed over, so a bubble row costs a map lookup rather than a hook. */
function useSpeakerLookup() {
  const directory = useUserDirectory();
  const agents = useAgentStore((s) => s.agents);
  const me = useAuthStore((s) => s.account?.user_id ?? null);
  return useMemo(() => {
    const agentOf = (id: string): InitiatorAgent | undefined =>
      agents[id]?.meta as InitiatorAgent | undefined;
    return (id: string) =>
      resolveInitiatorIdentity(id, me, directory, agentOf);
  }, [agents, directory, me]);
}

/** A 20px face in the left gutter of a peer bubble. Same primitives and the
 *  same registry lookup as the fullscreen group panel — a card that invented
 *  its own identity resolution would be the one surface that mislabels people. */
function MiniAvatar({
  id,
  who,
}: {
  id: string;
  who: ReturnType<ReturnType<typeof useSpeakerLookup>>;
}) {
  // `resolveInitiatorIdentity` answers `null` for the viewer and for an id
  // neither registry knows. In a group card, an unknown participant still needs
  // a face-shaped hole — a blank gutter reads as "this one has no author" and
  // throws the column out of line.
  if (!who) return <span className="w-5 shrink-0" />;
  const cls = "mt-0.5 shrink-0";
  if (who?.kind === "agent")
    return (
      <AgentAvatar
        agentId={id}
        displayName={who.displayName}
        avatarUrl={who.avatarUrl}
        version={who.version}
        builtinAvatarId={who.builtinAvatarId}
        size={AVATAR_SIZE}
        className={cls}
      />
    );
  return (
    <UserAvatar
      displayName={who?.displayName ?? ""}
      avatarUrl={who?.avatarUrl ?? null}
      builtinAvatarId={who?.builtinAvatarId ?? undefined}
      size={AVATAR_SIZE}
      className={cls}
    />
  );
}

/** The viewer's own face, in the right-hand gutter. The avatar set is only
 *  symmetric if mine is there too — a group card with faces on the left and
 *  bare bubbles on the right reads as "everyone else is somebody". */
function MiniMeAvatar() {
  const profile = useUserProfileStore((s) => s.profile);
  return (
    <UserAvatar
      displayName={profile.displayName}
      avatarUrl={profile.backendAvatarUrl ?? null}
      builtinAvatarId={profile.backendBuiltinAvatarId ?? undefined}
      size={AVATAR_SIZE}
      className="ml-1 mt-0.5 shrink-0"
    />
  );
}
