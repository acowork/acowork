/**
 * Agent Chat session — the PRIMARY agent surface on mobile (design 27 §6.1,
 * plan Wave 5.5). Same view model as Desktop's `AgentChatView`: a durable
 * transcript log where a run is a POINTER row (`execution_round`) whose content
 * is read from the child session at render time (ADR-135 §9 / D25 N2) — the
 * Chat keeps no copy of the work, and a pending decision is docked above the
 * composer, never a chat row. The storage is per round, the RENDERING is per
 * child SESSION: the layout layer (`lib/chatTranscriptGroups`) folds a session's
 * rows into one item, drawn as a DELEGATION BUBBLE (D25 — the retired run
 * block's fold, action row and in-place reply box are gone).
 *
 * Two delegation edges reach this transcript, and both are bubbles anchored to
 * the row that opened the turn (D25): the `execution_round` reference row
 * (`ChatRunBubble`) and the chat host's own `intent_send` call
 * (`ChatExecuteEventBubble`, from `lib/chatExecuteEvents`).
 *
 * The differences here are presentation-only, per §6.5:
 *
 *  - the bubble carries the state word and the run's latest answer; the work
 *    itself opens by tapping it (the execution session view);
 *  - a decision card is docked above the composer and its buttons live in a
 *    BOTTOM SHEET (mis-tap safety on a 390pt screen), and the second level of
 *    the `@` is a sheet too, not a popup anchored to the composer;
 *  - answering an addressing card RE-DELIVERS the human's own words, now
 *    addressed (D6) — the same channel, the same row id, so the transcript
 *    keeps one message.
 *
 * "In progress" is positive evidence only (D9): the single waiting line this
 * surface may paint is about a send THIS device made, keyed by the id its own
 * response carried, and it ends where the transcript answers that id — the
 * round's reference row, the router's reply, or a receipt. A transcript SHAPE
 * ("the newest human row has no answer") is still not evidence, so a dead node
 * never keeps looking busy; and the same flag that shows the line locks the
 * composer, because this Chat has no queue to absorb a second send racing a
 * router still deciding the first. A round's liveness rides on the bubble, off
 * the `pending` projection read — a transcript shape must never stand in for
 * liveness.
 *
 * Deliberately NOT here: agent thinking, tool calls, execution process — those
 * live behind the bubble's drill into the execution session view, not in the
 * chat stream (§6).
 *
 * Freshness: the `chat/changed` doorbell (content-free) fans out into
 * `wakeAgentChat()` → HTTP re-read; plus an immediate refresh on mount and
 * on foreground return. No streaming, ever, in v1 (design doc 25 §8).
 */

import { t as tr } from '../../i18n'
import { Fragment, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { AtSign, ChevronDown, History, Quote, Send } from 'lucide-react'
import { NavBar } from '../../components/NavBar'
import { useNavStore } from '../../stores/navStore'
import { useAuthStore } from '../../stores/authStore'
import { useAgentStore } from '../../stores/agentStore'
import { useChatStore } from '../../stores/chatStore'
import { useChatBlocks } from '../../stores/chatBlockStore'
import { useChatSessionStore, type ChatAddress } from '../../stores/chatSessionStore'
import { AuthImage } from '../../components/AuthImage'
import { BUILTIN_ICONS, BUILTIN_ICON_IDS } from '../../lib/builtinIcons'
import { daySeparator, timeGapSeparator } from '../../lib/time'
import { useStickToBottom } from '../../lib/stickToBottom'
import { Banner } from '../../components/ui'
import { EdgeSwipe } from '../../components/EdgeSwipe'
import { AttachmentViewer } from '../../components/AttachmentViewer'
import { MessageAttachments } from '../../components/MessageAttachments'
import { ChatRunBubble } from '../../components/ChatRunBubble'
import { ChatExecuteEventBubble } from '../../components/ChatExecuteEvents'
import { RoundCardDock } from '../../components/RoundCardDock'
import { ChatNoticeRow } from '../../components/ChatNoticeRow'
import { DeliveryAlertLine } from '../../components/DeliveryAlertLine'
import { ChatAddressSheet, type AddressPick } from '../../components/ChatAddressSheet'
import { answerWithChoice, directCardAddress, mayAnswerCard, type CardChoice } from '../../lib/chatCardAnswer'
import { fetchCardAnswer } from '../../lib/api'
import { turnInflight, resolveExpectedResponders } from '../../lib/chatTurnInflight'
import {
  hostTurnState,
  useChatHostSessionMap,
  useChatHostStatus,
} from '../../lib/useChatHostSessionId'
import { useChatExecuteEvents } from '../../lib/useChatExecuteEvents'
import { NO_GROUPS, groupEventsByRow } from '../../lib/chatExecuteEvents'
import { activeRoundCard, buildTranscriptItems, type TranscriptItem } from '../../lib/chatTranscriptGroups'
import { renderMarkdown } from '../../lib/markdown'
import { chatSessionSource, type ChatAttachment } from '../../lib/chatAttachment'
import type { ChatBlockEntry, ChatMessageRow } from '../../lib/types'

function pickIconId(seed: string): string | null {
  if (BUILTIN_ICON_IDS.length === 0 || !seed) return null
  let h = 0
  for (let i = 0; i < seed.length; i++) h = (seed.charCodeAt(i) + (h << 5) - h) | 0
  return BUILTIN_ICON_IDS[Math.abs(h) % BUILTIN_ICON_IDS.length] ?? null
}

/** The render key of a transcript row. A folded block is keyed by its ANCHOR row
 *  — the newest of its session — so the list key tracks the item the reader sees,
 *  not one of the rows hidden inside it. */
function rowKeyOf(row: ChatMessageRow): string {
  return `${row.seq}-${row.meta?.message_id ?? ''}`
}

/** The row an item is positioned by: a block sits where its newest round is. */
function itemOf(item: TranscriptItem): ChatMessageRow {
  return item.kind === 'run' ? item.anchorRow : item.row
}

/** A pending continuation of one round: the reference row's id (what the send
 *  files as `in_reply_to`, ADR-106 D6 level 1) and the question the human is
 *  answering, shown in the composer chip. A card no longer has a chat row of
 *  its own, so the block is what hands this over. */
interface ReplyTarget {
  id: string
  quote: string
}

export function AgentChatScreen() {
  const pop = useNavStore((s) => s.pop)
  const push = useNavStore((s) => s.push)
  const agentId = useChatStore((s) => s.selectedAgentId)
  const agent = useAgentStore((s) => (agentId ? s.agents[agentId]?.info : undefined))
  const me = useAuthStore((s) => s.me)
  const baseUrl = useAuthStore((s) => s.baseUrl)

  const st = useChatSessionStore((s) => (agentId ? s.byAgent[agentId] : undefined))
  const sessionId = st?.sessionId ?? null
  const win = useChatSessionStore((s) => (sessionId ? s.windows[sessionId] : undefined))
  const sending = useChatSessionStore((s) => (sessionId ? s.sending[sessionId] ?? false : false))
  // The turn this device sent and has not seen an outcome for. `sending` alone
  // only covers the POST (~150 ms measured); the claim carries the wait through
  // to the row the turn actually produces.
  const inflightTurn = useChatSessionStore((s) => (sessionId ? s.inflight[sessionId] : undefined))

  const [draft, setDraft] = useState('')
  /** D6 level 1: this draft continues one named round. */
  const [replyTo, setReplyTo] = useState<ReplyTarget | null>(null)
  /** The second level of the `@` (D7). On this surface the first level is
   *  degenerate — one agent — so the human names only the task. `addressStage`
   *  is "the sheet is open", `address` is "what was chosen for this draft". */
  const [addressStage, setAddressStage] = useState(false)
  const [address, setAddress] = useState<AddressPick | null>(null)
  /** A best-effort action that could not be carried out says so once, briefly
   *  (a locate that found no block in the loaded window; a card that can never
   *  be answered again). No toast primitive exists on mobile, so it rides a
   *  transient pill above the composer. */
  const [transientHint, setTransientHint] = useState<string | null>(null)
  // The scroll container, kept in a ref object alongside the hook's callback
  // ref, so a locate can find a block's DOM node (mobile is not virtualized —
  // every loaded row is in the tree).
  const containerRef = useRef<HTMLDivElement | null>(null)
  /** The uploaded file whose viewer is open. Held here, above the list, so a
   *  poll tick that re-renders (or re-keys) a row cannot close the overlay. */
  const [viewing, setViewing] = useState<ChatAttachment | null>(null)

  useEffect(() => {
    if (agentId) void useChatSessionStore.getState().openAgent(agentId)
  }, [agentId])

  const rows = useMemo(() => (win ? [...win.older, ...win.tail] : []), [win])
  // ADR-135 D22: the chat host's own session — its `session_state` is the real
  // status, and the send claim below is only a hedge over the router's latency.
  const hostMap = useChatHostSessionMap(agentId ? [agentId] : [], sessionId ?? undefined)
  const hostSid = (agentId && hostMap[agentId]) || null
  const hostFact = useChatHostStatus(agentId ?? undefined, hostSid)
  // The claim is the device's own guess; an idle host is positive evidence the
  // turn is over — the same D9 rule read the other way round.
  const { turnLive, composerLocked, working } = hostTurnState(
    turnInflight(rows, inflightTurn),
    hostFact,
    sending,
  )
  // The turn header's face (ADR-106 revision 2026-11-08): the claim's own
  // expected responder, resolved through the store the bubbles use. A claim
  // that names nobody, or names an agent this device cannot resolve, keeps the
  // centered line — a header without a name to put on it is not an upgrade.
  const turnHeaderAgent: string | null = (() => {
    const ids = inflightTurn?.responders ?? []
    if (ids.length !== 1 || ids[0] !== agentId || !agent) return null
    return agent.name || null
  })()
  // Hand the claim back as soon as a row answers it, so nothing keeps
  // asserting a turn the transcript has already settled.
  useEffect(() => {
    if (!sessionId || !inflightTurn) return
    if (turnInflight(rows, inflightTurn)) return
    useChatSessionStore.getState().settleTurn(sessionId, inflightTurn.messageId)
  }, [rows, inflightTurn, sessionId])
  // The fold (ADR-135 §9 / D25): the reference rows of ONE child session become
  // ONE block item, and the question rows they were built from fold inside it.
  // Memoized on the window, so a composer keystroke keeps every item identity
  // that `ItemView`'s memo needs.
  const layout = useMemo(() => buildTranscriptItems(rows, rowKeyOf), [rows])
  const items = layout.items
  // Every round's block read, in ONE batched hook: the bubbles need the newest
  // read for their state word, the dock needs any round parked on a decision
  // (ADR-135 D25 N3). The store dedupes the refs, so this is the same single
  // request the blocks used to make.
  const runRefs = useMemo(
    () => items.flatMap((i) => (i.kind === 'run' ? i.rounds.map((r) => r.ref) : [])),
    [items],
  )
  const entries = useChatBlocks(sessionId ?? '', runRefs)
  const dockedCard = useMemo(() => activeRoundCard(items, entries), [items, entries])
  // ADR-135 D25: the chat→execute delegations this host log proves, bucketed
  // under the chat row that opened each turn. Grouping happens after the fold
  // so an event its run bubble already narrates is dropped instead of drawn
  // twice, and an event whose row is outside the loaded window has nowhere to
  // go — it is dropped, never stacked at the tail.
  const execEvents = useChatExecuteEvents(hostMap)
  const eventGroups = useMemo(() => groupEventsByRow(items, execEvents), [items, execEvents])
  const { ref: scrollRef, stickNow, atBottom } = useStickToBottom([rows.length, sessionId], sessionId, () => {
    if (sessionId) void useChatSessionStore.getState().loadOlder(sessionId)
  })

  /** The one write path of this surface. No trim guard: a re-delivered message
   *  may legitimately be attachment-only, and the composer gates itself. */
  const deliver = (text: string, inReplyTo?: string, attachmentIds?: string[], addr?: ChatAddress) => {
    if (!sessionId) return
    setDraft('')
    setReplyTo(null)
    setAddress(null)
    // Sending re-claims the follow (the IM convention), before the echo lands.
    stickNow()
    void useChatSessionStore
      .getState()
      .sendText(sessionId, text, inReplyTo, attachmentIds, addr, resolveExpectedResponders({ peer: agentId }))
  }

  const send = () => {
    const text = draft.trim()
    if (!text || composerLocked || !sessionId) return
    // A level-1 reply already names its session, so the address the human picked
    // for a plain message must not ride that send — the two are contradictory
    // instructions and the refusal belongs to the backend, not to a guess here.
    const chosen = replyTo ? null : address
    // ADR-106 revision 2026-11-04: a typed `@session` is now material, never a
    // delivery — the composer carries `refs` (the picked coordinates) and the
    // Gateway pins each round at send time. "new task" is still `forceNew`.
    const wire: ChatAddress | undefined = chosen?.refs?.length
      ? { refs: chosen.refs }
      : chosen?.forceNew
        ? { forceNew: true }
        : undefined
    deliver(text, replyTo?.id, undefined, wire)
  }

  /** Answering an addressing card (ADR-106 D6): re-send the human's OWN words
   *  with the address they just chose, keyed by the original row's id so the
   *  transcript keeps one message instead of narrating the decision twice. */
  const answerCard = async (card: ChatMessageRow, choice: CardChoice) => {
    const cardId = card.meta?.message_id
    if (!cardId || !sessionId) return
    const lookup = await fetchCardAnswer(sessionId, cardId)
    if (!lookup.ok) {
      // A spent card (`already_answered`) closes itself on the next projection
      // read; `gone` is the one the human has to be told about, because those
      // buttons will never work again.
      if (lookup.reason === 'gone') setTransientHint(tr('这张卡片已无法回答'))
      return
    }
    const answer = answerWithChoice(lookup.facts, choice)
    if (!answer) return
    deliver(answer.text, undefined, answer.attachmentIds, directCardAddress(answer))
  }

  /** A `pause` card's continue is not an answer of its own: the human's words
   *  make the NEXT turn of that round, so this only addresses the composer. */
  const replyToRound = (rowId: string, quote: string) => {
    setReplyTo({ id: rowId, quote })
    setAddress(null)
  }

  /** ADR-106 revision 2026-11-04: "去续投" / a source-chip click locate the run's
   *  bubble. Mobile is not virtualized, so the bubble's DOM node is found by the
   *  execution session it names and scrolled into view. A run with no bubble in
   *  the loaded window answers with a transient hint and no auto-paging (v1). */
  const handleLocateRef = (execSessionId: string) => {
    setAddressStage(false)
    const scope = containerRef.current
    if (!scope || !execSessionId) {
      setTransientHint(tr('任务块不在已加载历史'))
      return
    }
    const el = scope.querySelector<HTMLElement>(
      `[data-session$="|${execSessionId}"]`,
    )
    if (!el) {
      setTransientHint(tr('任务块不在已加载历史'))
      return
    }
    el.scrollIntoView({ behavior: 'smooth', block: 'center' })
  }

  // Auto-dismiss the pill; the action already parked wherever it could.
  useEffect(() => {
    if (!transientHint) return
    const id = setTimeout(() => setTransientHint(null), 2600)
    return () => clearTimeout(id)
  }, [transientHint])

  /** §6.5: the bubble's drill — the existing execution-session screen, reached
   *  the same way the inbox reached it before the primary surface moved to the
   *  Chat session. The run names the instance that hosts the round, so this
   *  takes it rather than assuming it is the agent on screen. */
  const openExec = (instanceId: string, execSid: string) => {
    if (!instanceId || !execSid) return
    void useChatStore.getState().openSession(instanceId, execSid).then(() => push('chat/detail'))
  }

  /** History entry: the old inbox tap path (pick the newest execution
   *  session), kept reachable from the navbar while multi-session UX for
   *  chat sessions is still desktop-only (§6.1). */
  const openHistory = async () => {
    if (!agentId) return
    await useAgentStore.getState().refreshSessions(agentId)
    const list = useAgentStore.getState().agents[agentId]?.sessions ?? []
    const newest = list.slice().sort((x, y) => (y.updated_at ?? 0) - (x.updated_at ?? 0))[0]
    if (newest) await useChatStore.getState().openSession(agentId, newest.session_id)
    push('chat/detail')
  }

  const agentAvatar: ReactNode = (() => {
    if (!agent) return <span>{'?'}</span>
    const picked = pickIconId(agent.name)
    const fallbackSrc = agent.icon && BUILTIN_ICONS[agent.icon] ? BUILTIN_ICONS[agent.icon] : BUILTIN_ICONS[picked ?? '']
    const fallbackEl = fallbackSrc ? <img src={fallbackSrc} alt="" /> : <span>{agent.name.charAt(0)}</span>
    if (agent.avatar && agentId) {
      const url = `${baseUrl}/api/agents/${encodeURIComponent(agentId)}/avatar-file?path=${encodeURIComponent(agent.avatar)}`
      return <AuthImage src={url} fallback={fallbackEl} />
    }
    return fallbackEl
  })()
  const myName = me?.display_name || me?.username || tr('我')
  const meAvatar: ReactNode = (() => {
    if (!me) return <span>{'?'}</span>
    const picked = pickIconId(myName)
    const fallbackSrc = me.builtin_avatar && BUILTIN_ICONS[me.builtin_avatar] ? BUILTIN_ICONS[me.builtin_avatar] : BUILTIN_ICONS[picked ?? '']
    const fallbackEl = fallbackSrc ? <img src={fallbackSrc} alt="" /> : <span>{myName.charAt(0)}</span>
    if (me.avatar) {
      const url = `${baseUrl}/api/users/${encodeURIComponent(me.user_id)}/avatar-file?path=${encodeURIComponent(me.avatar)}`
      return <AuthImage src={url} fallback={fallbackEl} />
    }
    return fallbackEl
  })()

  if (!agentId) {
    return (
      <EdgeSwipe onBack={() => pop()}>
        <div className="screen">
          <NavBar onBack={() => pop()} title={tr('会话')} />
          <div className="empty-state">{tr('未选择 Bot，请返回重试')}</div>
        </div>
      </EdgeSwipe>
    )
  }

  const failed = st?.resolved && !sessionId

  return (
    <EdgeSwipe onBack={() => pop()}>
      <div className="screen">
        <NavBar
          onBack={() => pop()}
          title={agent?.name ?? agentId}
          action={{
            icon: <History size={22} aria-hidden />,
            label: tr('历史会话'),
            onClick: () => void openHistory(),
          }}
        />

        {failed ? <Banner tone="error">{tr('无法打开与该 Bot 的会话，请返回重试')}</Banner> : null}

        <div
          className="scroll scroll-chat"
          ref={(el) => {
            containerRef.current = el
            if (typeof scrollRef === 'function') scrollRef(el)
          }}
        >
          {win?.loadingOlder ? <div className="time-sep">{tr('载入更早消息…')}</div> : null}
          {!st?.resolved || (!win?.loaded && !failed) ? (
            <div className="empty-state">{tr('载入中…')}</div>
          ) : null}
          {st?.resolved && !failed && win?.loaded && rows.length === 0 ? (
            <div className="empty-state">{tr('还没有消息，发一条开始对话')}</div>
          ) : null}
          {items.map((item, i) => {
            const row = item.kind === 'run' ? item.anchorRow : item.row
            const prev = i > 0 ? itemOf(items[i - 1]!) : null
            const sep = prev ? daySeparator(prev.ts, row.ts) ?? timeGapSeparator(prev.ts, row.ts) : null
            // Consecutive-message grouping (IM convention): a speaker run
            // wears its avatar+name once, at its head. A later item from the
            // same speaker is a continuation — no header, tighter rhythm. A
            // time separator breaks the run: the header returns, because the
            // gap the reader sees is now the separator's, not the group's.
            const speaker = speakerOf(item, me?.user_id)
            const prevSpeaker = prev != null ? speakerOf(items[i - 1]!, me?.user_id) : null
            const showHeader = prev == null || sep != null || prevSpeaker !== speaker
            return (
              <Fragment key={rowKeyOf(row)}>
                {sep ? <div className="time-sep">{sep}</div> : null}
                <ItemView
                  item={item}
                  entries={entries}
                  showHeader={showHeader}
                  chatSessionId={sessionId ?? ''}
                  isSelf={row.from === me?.user_id}
                  selfAvatar={meAvatar}
                  selfName={myName}
                  agentAvatar={agentAvatar}
                  agentName={agent?.name ?? 'Agent'}
                  onJumpToExec={openExec}
                  // The card asks the person who spoke, and in local mode there
                  // is exactly one person but no id to compare against.
                  onChooseCard={
                    item.kind === 'row' && mayAnswerCard(item.row, me?.user_id ?? '')
                      ? answerCard
                      : undefined
                  }
                  onOpenAttachment={setViewing}
                  onLocateRef={handleLocateRef}
                />
                {(eventGroups.get(item) ?? NO_GROUPS).map((group) => (
                  <ChatExecuteEventBubble
                    key={`exec-event-${group.key}`}
                    group={group}
                    showHeader={showHeader}
                    showHeaderAvatar={agentAvatar}
                    agentName={agent?.name ?? 'Agent'}
                    onOpen={openExec}
                  />
                ))}
              </Fragment>
            )
          })}
          {/* D9: the only "working on it" statement this surface may paint is
              about a send of its own — never about the transcript's shape. It
              ends at the first row that answers the send (the round's reference
              row, the router's reply, a receipt), so it cannot fake liveness for
              a node that is gone; and the round's own liveness rides inside its
              block, off the `pending` projection read.
              ADR-106 revision (2026-11-08, the turn header): while the claim is
              live AND the claim itself names this chat's peer, the wait wears
              the peer's face and name, and the block's own header takes over at
              the same anchor when the first answering row lands. The peer comes
              from the claim's `responders` — recorded at send time by
              `resolveExpectedResponders` — not from `agentId` at render time:
              a legacy claim, or one this surface never armed, keeps the
              centered line. The POST-in-flight moment does too. */}
          {working ? (
            turnLive && turnHeaderAgent ? (
              <div className="chat-turn-header" role="status">
                <div className="msg-avatar">{agentAvatar}</div>
                <div className="msg-sender">
                  <span className="msg-sender-name">{turnHeaderAgent}</span>
                  {/* The role, on the tier the regular agent message header
                      gives it (`.msg-sender-role`) — this header IS that
                      header plus the claim's word, so the role has to be in
                      place before the turn's answer rows land under it. The
                      claim names one responder here (`ids.length !== 1` keeps
                      the centered line), so there is no fan-out list to
                      disambiguate. */}
                  {agent?.role ? <span className="msg-sender-role">{agent.role}</span> : null}
                  {/* The claim's word in the execution surface's status-line
                      grammar (`.status-line`: pulse dot + 13px text) —
                      "someone is busy" reads the same on both surfaces. */}
                  <span className="chat-turn-header-status">
                    <span className="status-pulse" aria-hidden />
                    <span>{tr('正在处理…')}</span>
                  </span>
                </div>
              </div>
            ) : (
              <div className="chat-turn-status" role="status">
                <span className="chat-turn-status-text chat-turn-status-text-live">
                  {agent?.name ? tr('{{name}}正在处理…', { name: agent.name }) : tr('正在处理…')}
                </span>
              </div>
            )
          ) : null}
          {/* Back-to-bottom arrow — visible only while the reader has scrolled
              up off the tail (and there is content). Tapping is the explicit
              act that re-claims the follow, the same convention the "N new
              messages" pill encodes on the human thread. `position: sticky`
              rather than an overlay, for the same reason as that pill: it only
              ever sits below the reader's position, so showing it cannot shift
              what they are looking at. */}
          {atBottom === false && rows.length > 0 ? (
            <button
              type="button"
              className="chat-scroll-pill"
              onClick={stickNow}
              aria-label={tr('回到底部')}
            >
              <ChevronDown size={20} aria-hidden />
            </button>
          ) : null}
        </div>

        {/* What this draft carries. Each instruction is shown because one the
            surface swallowed would be indistinguishable from one never given —
            and a reference is material the human attached, shown as its own chip
            so it can be dropped one at a time (ADR-106 D7, rev 2026-11-04). */}
        {replyTo || address ? (
          <div className="composer-chips">
            {replyTo ? (
              <span className="composer-chip">
                <span className="composer-chip-text">
                  {tr('回复 {{quote}}', { quote: replyTo.quote.slice(0, 30) })}
                </span>
                <button
                  type="button"
                  className="composer-chip-clear"
                  onClick={() => setReplyTo(null)}
                  aria-label={tr('取消回复')}
                >
                  ×
                </button>
              </span>
            ) : address ? (
              <>
                {address.forceNew ? (
                  <span className="composer-chip">
                    <span className="composer-chip-text">{tr('新任务')}</span>
                    <button
                      type="button"
                      className="composer-chip-clear"
                      onClick={() => setAddress(null)}
                      aria-label={tr('清除地址')}
                    >
                      ×
                    </button>
                  </span>
                ) : null}
                {(address.refs ?? []).map((r) => {
                  const key = `${r.agentInstanceId}|${r.sessionId}`
                  const label = address.labels?.[key] || r.sessionId
                  return (
                    <span key={key} className="composer-chip composer-ref-chip">
                      <Quote className="composer-ref-icon" aria-hidden />
                      <span className="composer-chip-text">{label}</span>
                      <button
                        type="button"
                        className="composer-chip-clear"
                        onClick={() => {
                          const rest = (address.refs ?? []).filter(
                            (x) => `${x.agentInstanceId}|${x.sessionId}` !== key,
                          )
                          const labels = { ...(address.labels ?? {}) }
                          delete labels[key]
                          setAddress(
                            rest.length > 0
                              ? { refs: rest, labels, forceNew: address.forceNew }
                              : address.forceNew
                                ? { forceNew: true }
                                : null,
                          )
                        }}
                        aria-label={tr('移除引用')}
                      >
                        ×
                      </button>
                    </span>
                  )
                })}
              </>
            ) : null}
          </div>
        ) : null}

        {transientHint ? (
          <div className="composer-locate-hint" role="status">
            {transientHint}
          </div>
        ) : null}

        {/* ADR-135 D25 N3: the round's pending decision, parked at the bottom of
            the surface that owns the write entry — the bubble that named the run
            may be hundreds of rows up. */}
        <RoundCardDock
          docked={dockedCard}
          chatSessionId={sessionId ?? ''}
          onReplyToRound={replyToRound}
        />

        <div className="composer">
          <button
            type="button"
            className="composer-address"
            aria-label={tr('指定任务')}
            disabled={!sessionId || !!replyTo}
            onClick={() => setAddressStage(true)}
          >
            <AtSign className="composer-send-icon" aria-hidden />
          </button>
          <textarea
            className="composer-input"
            rows={1}
            placeholder={tr('发送消息')}
            aria-label={tr('消息输入框')}
            value={draft}
            disabled={composerLocked}
            onChange={(e) => setDraft(e.target.value)}
          />
          <button
            type="button"
            className="composer-send"
            aria-label={tr('发送')}
            title={turnLive ? tr('上一条消息正在处理中') : tr('发送')}
            disabled={composerLocked || !sessionId}
            onClick={send}
          >
            <Send className="composer-send-icon" aria-hidden />
          </button>
        </div>

        {addressStage && sessionId ? (
          <ChatAddressSheet
            instanceId={agentId}
            chatSessionId={sessionId}
            onPick={(pick) => {
              setAddress(pick.refs?.length || pick.forceNew ? pick : null)
              setAddressStage(false)
            }}
            onLocate={(sid) => handleLocateRef(sid)}
            onClose={() => setAddressStage(false)}
          />
        ) : null}

        {/* An uploaded file's viewer. Desktop parity: the same attachment the
            chat received is tappable on both surfaces. Only rendered with a
            session id, because the bytes are fetched through the session route
            (a group chat has no single account to scope them by). */}
        {viewing && sessionId ? (
          <AttachmentViewer
            source={chatSessionSource(sessionId)}
            attachment={viewing}
            onClose={() => setViewing(null)}
          />
        ) : null}
      </div>
    </EdgeSwipe>
  )
}

/* ------------------------------------------------------------------ */
/* Item rendering — the folded transcript (ADR-135 §9 / D25)            */
/* ------------------------------------------------------------------ */

/** Whose voice a transcript item carries — the input to consecutive-message
 *  grouping. A run block speaks as the agent; notices and interactions speak
 *  as neither side, so they always break a speaker run. */
function speakerOf(item: TranscriptItem, meId: string | undefined): 'self' | 'agent' | 'other' {
  if (item.kind === 'run') return 'agent'
  const row = item.row
  if (row.kind === 'user_message') return row.from === meId ? 'self' : 'agent'
  if (row.kind === 'agent_message') return 'agent'
  return 'other'
}

export interface RowProps {
  row: ChatMessageRow
  /** Consecutive-message grouping: `false` on a continuation row — the speaker
   *  already showed its face and name at the head of the run. Default `true`. */
  showHeader?: boolean
  /** The Chat this row belongs to: the block read is participation-checked
   *  against it (ADR-106 D10), so it is part of the address, not a filter. */
  chatSessionId: string
  isSelf: boolean
  selfAvatar: ReactNode
  selfName: string
  agentAvatar: ReactNode
  agentName: string
  onJumpToExec: (agentInstanceId: string, execSid: string) => void
  /** Answer an addressing card (D6 levels 3 and 5) by re-delivering the
   *  utterance it asks about, now addressed. Handed only to the person the card
   *  asked (D10) — `undefined` for anyone else. */
  onChooseCard?: (card: ChatMessageRow, choice: CardChoice) => void
  /** A tap on an uploaded file's capsule. The parent owns the viewer so one
   *  overlay serves every row in the list (and outlives re-renders of it). */
  onOpenAttachment: (attachment: ChatAttachment) => void
  /** ADR-106 revision 2026-11-04: click a reference source chip (or the `@`
   *  sheet's "去续投") to locate that run's bubble. A navigation, not an
   *  address — it never changes what a message carries. */
  onLocateRef?: (sessionId: string) => void
}

export function RowView(props: RowProps) {
  const {
    row,
    showHeader = true,
    isSelf,
    selfAvatar,
    selfName,
    agentAvatar,
    agentName,
    onChooseCard,
    onOpenAttachment,
    onLocateRef,
    chatSessionId,
  } = props

  if (row.kind === 'execution_round') {
    // A reference row that names no round (a missing coordinate) addresses
    // nothing, so it has no run to fold into and keeps its own explicit hole
    // (ADR-106 D3). Every row that DOES name a round is drawn by the session's
    // `ChatRunBubble` and reaches it as a `run` item — not as a row.
    return <div className="chat-notice"><span className="chat-notice-pill">{tr('本轮执行已不可用')}</span></div>
  }

  if (row.kind === 'system_notice') {
    // Delivery receipts, the budget receipt, and the addressing questions
    // (ADR-106 D6): quiet centered lines, never agent speech. The routing
    // milestones and the card-resolution receipt this branch used to paint are
    // gone from the stream.
    const noticeType = row.meta?.notice_type
    const choose =
      (noticeType === 'session_choice' || noticeType === 'confirm_continue') && onChooseCard
        ? (choice: CardChoice) => onChooseCard(row, choice)
        : undefined
    return <ChatNoticeRow row={row} onChoose={choose} />
  }

  if (row.kind === 'interaction_request') {
    // A run's pending decision is no longer a chat row (ADR-106 D8): it is
    // docked above the composer (`RoundCardDock`), where answering it also
    // belongs. Old transcripts still carry these rows and the log keeps
    // recording them — neither may resurrect a decision that is answered
    // somewhere else now, so this paints nothing.
    return null
  }

  if (row.kind === 'user_message' || row.kind === 'agent_message') {
    const fromAgent = row.kind === 'agent_message'
    // A message that continues a round (`in_reply_to` = the reference row) needs
    // no quote above it: the bubble it answers is the row directly beneath.
    return (
      <div className={`msg-group${isSelf ? ' msg-group-self' : ' msg-group-peer'}${showHeader ? '' : ' msg-group-cont'}`}>
        {showHeader ? (
          <div className="msg-header">
            <div className="msg-avatar">{isSelf ? selfAvatar : fromAgent ? agentAvatar : '?'}</div>
            <div className="msg-sender">
              <span className="msg-sender-name">{isSelf ? selfName : agentName}</span>
            </div>
          </div>
        ) : null}
        <div className="msg-stack">
          {/* Desktop's grammar: the attachments are a ROW above the bubble, not
              content inside it. Images paint as a thumbnail tile (the `?thumb=1`
              sidecar), everything else keeps the name+size capsule. */}
          <MessageAttachments
            attachments={row.attachments ?? []}
            source={chatSessionSource(chatSessionId)}
            onOpen={onOpenAttachment}
            side={isSelf ? 'own' : 'peer'}
          />
          {row.body ||
          row.meta?.exec_attachments?.length ||
          (isSelf && row.meta?.refs?.length) ||
          row.delivery?.alert ||
          // A bodyless row with no files of its own still says so (ADR-106 D12);
          // a bodyless row that IS a file says nothing — the tile is the message.
          !(row.attachments?.length ?? 0) ? (
          <div className={`bubble${isSelf ? ' bubble-self' : ' bubble-peer'}`}>
            {/* Only the Chat Router's own answer is written as `agent_message`
                now (ADR-106 D12) — a plain-text reply to something that opened
                no run. A bodyless row with nothing else has nothing to say; the
                placeholder keeps it from collapsing into an empty bubble. */}
            {row.body ? (
              <div className={`bubble-text${row.kind === 'user_message' ? ' bubble-raw' : ''}`}>
                {row.kind === 'user_message' ? (
                  row.body
                ) : (
                  renderMarkdown(row.body)
                )}
              </div>
            ) : (
              <span className="bubble-empty">{tr('（无内容）')}</span>
            )}
            {/* ADR-100 D12: a turn sent from an execution view carries that run's
                attached items as labels only — the file belongs to the execution
                session, not to this chat, so there is nothing to open. They still
                paint, because a task sent with a file and no words must not read
                as an empty bubble. */}
            {row.meta?.exec_attachments && row.meta.exec_attachments.length > 0 ? (
              <div className="chat-attachments">
                {row.meta.exec_attachments.map((l, i) => (
                  <span key={`exec-${i}-${l.filename}`} className="chat-attachment-chip chat-attachment-label">
                    {l.filename}
                  </span>
                ))}
              </div>
            ) : null}
            {/* ADR-106 revision 2026-11-04: the `@session` material attached to
                this utterance, read off the row's pinned `meta.refs` (no new
                read). Source chips under the bubble — the human sees what they
                quoted and one tap jumps to that run's block. */}
            {isSelf && row.meta?.refs && row.meta.refs.length > 0 ? (
              <div className="chat-ref-chips">
                {row.meta.refs.map((r) => (
                  <button
                    key={`${r.agent_instance_id}|${r.session_id}|${r.round_id}`}
                    type="button"
                    className="chat-ref-chip"
                    onClick={() => onLocateRef?.(r.session_id)}
                    title={r.session_id}
                  >
                    <Quote className="chat-ref-chip-icon" aria-hidden />
                    <span className="chat-ref-chip-text">{r.session_id}</span>
                  </button>
                ))}
              </div>
            ) : null}
            {/* A send that failed, while it is still news (ADR-105 D5 rev.
                2026-11-06): served live on this row, never a transcript row, and
                gone on its own clock — a phone left open must not keep a dead
                receipt on screen either. */}
            {row.delivery?.alert ? (
              <DeliveryAlertLine alert={row.delivery.alert} align={isSelf ? 'end' : 'start'} />
            ) : null}
          </div>
          ) : null}
        </div>
      </div>
    )
  }

  // Unknown kind (forward-compat): a plain notice line, never a blank hole.
  return (
    <div className="chat-notice">
      <span className="chat-notice-pill">{row.body}</span>
    </div>
  )
}

export interface ItemProps extends Omit<RowProps, 'row'> {
  item: TranscriptItem
  /** Every run round's block read — the bubble's state word and latest answer. */
  entries: Record<string, ChatBlockEntry | undefined>
}

/** One item of the folded transcript: a run's delegation bubble, or a row.
 *  The layout layer (`lib/chatTranscriptGroups`) decides the fold; this is where
 *  it becomes a component. */
export function ItemView({ item, entries, ...rowProps }: ItemProps) {
  if (item.kind === 'run') {
    return (
      <ChatRunBubble
        block={item}
        entries={entries}
        // A bubble wears the avatar and name a message bubble wears — the run
        // speaks as the agent — unless it continues a speaker run that already
        // showed its header (consecutive-message grouping, same rule as
        // RowView).
        showHeader={rowProps.showHeader ?? true}
        showHeaderAvatar={rowProps.agentAvatar}
        agentName={rowProps.agentName}
        onOpen={rowProps.onJumpToExec}
      />
    )
  }
  return <RowView {...rowProps} row={item.row} />
}
