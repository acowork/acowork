/**
 * Group Chat session — the mobile surface for a `project_group` / `user_group`
 * (design 27 §4.4 / §5.3, §6.5), the multi-party twin of `AgentChatScreen`.
 *
 * Same view model as the 1:1 surface — a durable transcript log whose runs are
 * POINTER rows read from the child session (ADR-135 §9 / D25 N2), each drawn as
 * a delegation bubble, a pending card docked above the composer — and the same
 * window machinery (`chatSessionStore.windows`
 * is keyed by session id, so paging / refresh / the doorbell are shared
 * verbatim). What is different is the party structure:
 *
 *  - every row wears ITS speaker: name + avatar resolved from the session
 *    roster (agents off the local registry, humans off the account directory),
 *    own rows right-aligned;
 *  - the first level of the `@` is real here: the mention picker lists every
 *    participant, `@Agent` is a delivery target (it wakes), `@person` is a
 *    mention that wakes nothing (§5.3.1). The client resolves `@Name` text
 *    into the targets list — the Gateway never parses free text;
 *  - every send takes the intent channel: an un-addressed send archives
 *    the row (no bot woken); talking to a bot requires `@` or a later
 *    in-place re-address (long-press / context menu → Sheet →
 *    `POST /api/intents/address`). A mention send fans out one turn per
 *    target. A block's in-place reply is the level-1 branch of the same
 *    entry;
 *  - the second level of the `@` opens per mentioned AGENT (the runs to
 *    quote as material are that agent's), same sheet as the 1:1 surface,
 *    `surface='group'`.
 *
 * Mobile deltas (§6.5): the picker, the member list, and the re-address
 * picker are BOTTOM SHEETS (no hover, no anchored popup); the transcript
 * is not virtualized; no upload in the composer yet (parity with the 1:1
 * mobile surface).
 *
 * Freshness: the same content-free `chat/changed` doorbell (main.tsx wakes
 * this window through `chatSessionStore.wake()` and re-reads the group list
 * through `projectGroupStore`); reading the window marks the session read
 * server-side, so the inbox badge clears on the next list re-read.
 */

import { t as tr } from '../../i18n'
import { Fragment, useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { ChevronsDown, Ellipsis, Quote } from 'lucide-react'
import { NavBar, NAV_GLYPH } from '../../components/NavBar'
import { Composer } from '../../components/Composer'
import { ComposerPlus, ComposerUploadChips } from '../../components/ComposerPlus'
import { composerButtonState } from '../../lib/composerButton'
import { useComposerUploads } from '../../lib/useComposerUploads'
import { uploadChatAttachment } from '../../lib/api'
import {
  GroupDocsSheet,
  GroupMembersSheet,
  GroupPanelMenu,
  GroupTasksSheet,
  GroupWorkflowSheet,
  type GroupMemberRow,
} from '../../components/GroupPanelSheets'
import { groupPanelsFor, type GroupPanelKind } from '../../lib/groupPanels'
import { AttachedRefChips } from '../../components/AttachedRefChips'
import { useNavStore } from '../../stores/navStore'
import { useAuthStore } from '../../stores/authStore'
import { useAgentStore } from '../../stores/agentStore'
import { useChatStore } from '../../stores/chatStore'
import { useChatBlocks } from '../../stores/chatBlockStore'
import { useProjectGroupStore } from '../../stores/projectGroupStore'
import {
  useChatSessionStore,
  type ChatAddress,
} from '../../stores/chatSessionStore'
import { AuthImage } from '../../components/AuthImage'
import { BUILTIN_ICONS, BUILTIN_ICON_IDS } from '../../lib/builtinIcons'
import { daySeparator, timeGapSeparator } from '../../lib/time'
import { useStickToBottom } from '../../lib/stickToBottom'
import { Banner, Sheet } from '../../components/ui'
import { EdgeSwipe } from '../../components/EdgeSwipe'
import { AttachmentViewer } from '../../components/AttachmentViewer'
import { MessageAttachments } from '../../components/MessageAttachments'
import { ChatRunBubble } from '../../components/ChatRunBubble'
import { RoundCardDock } from '../../components/RoundCardDock'
import { ChatNoticeRow } from '../../components/ChatNoticeRow'
import { DeliveryAlertLine } from '../../components/DeliveryAlertLine'
import {
  answerWithChoice,
  groupCardAddress,
  mayAnswerCard,
  type CardChoice,
} from '../../lib/chatCardAnswer'
import { fetchCardAnswer } from '../../lib/api'
import { turnInflight, resolveExpectedResponders } from '../../lib/chatTurnInflight'
import {
  hostTurnState,
  useChatHostSessionMap,
  useChatHostStatus,
} from '../../lib/useChatHostSessionId'
import { useChatExecuteEvents } from '../../lib/useChatExecuteEvents'
import { NO_GROUPS, groupEventsByRow } from '../../lib/chatExecuteEvents'
import { ChatExecuteEventBubble } from '../../components/ChatExecuteEvents'
import { activeRoundCard, buildTranscriptItems, type TranscriptItem } from '../../lib/chatTranscriptGroups'
import {
  applyMention,
  detectMention,
  filterMentionCandidates,
  resolveMentions,
  rowToTargets,
  type MentionCandidate,
} from '../../lib/groupMentions'
import { renderMarkdown } from '../../lib/markdown'
import { chatSessionSource, type ChatAttachment } from '../../lib/chatAttachment'
import type { ChatBlockEntry, ChatMessageRow } from '../../lib/types'

function pickIconId(seed: string): string | null {
  if (BUILTIN_ICON_IDS.length === 0 || !seed) return null
  let h = 0
  for (let i = 0; i < seed.length; i++) h = (seed.charCodeAt(i) + (h << 5) - h) | 0
  return BUILTIN_ICON_IDS[Math.abs(h) % BUILTIN_ICON_IDS.length] ?? null
}

function rowKeyOf(row: ChatMessageRow): string {
  return `${row.seq}-${row.meta?.message_id ?? ''}`
}

function itemOf(item: TranscriptItem): ChatMessageRow {
  return item.kind === 'run' ? item.anchorRow : item.row
}

interface ReplyTarget {
  id: string
  quote: string
}

/** What a participant id resolves to on this surface. */
interface ParticipantWho {
  name: string
  isAgent: boolean
  avatarUrl: string | null
  builtinAvatarId: string | null
}

export function GroupChatScreen() {
  const pop = useNavStore((s) => s.pop)
  const push = useNavStore((s) => s.push)
  const activeGroupId = useProjectGroupStore((s) => s.activeGroupId)
  const group = useProjectGroupStore((s) =>
    s.groups.find((g) => g.session_id === s.activeGroupId) ?? null,
  )
  const me = useAuthStore((s) => s.me)
  const baseUrl = useAuthStore((s) => s.baseUrl)
  const agents = useAgentStore((s) => s.agentList)
  const users = useAgentStore((s) => s.users)

  const win = useChatSessionStore((s) => (activeGroupId ? s.windows[activeGroupId] : undefined))
  const sending = useChatSessionStore((s) => (activeGroupId ? s.sending[activeGroupId] ?? false : false))
  const inflightTurn = useChatSessionStore((s) => (activeGroupId ? s.inflight[activeGroupId] : undefined))
  /* A pending reference IS content: pointing the agent at a document and saying
   * nothing is a real send (the Gateway's content gate accepts it), so the
   * composer must not require a sentence on top of it. */
  const hasPendingRefs = useChatSessionStore(
    (s) => (activeGroupId ? (s.attachedRefs[activeGroupId]?.length ?? 0) > 0 : false),
  )

  const [draft, setDraft] = useState('')
  const [replyTo, setReplyTo] = useState<ReplyTarget | null>(null)
  /** The typed `@` token under the caret: `query` filters the list, `start` is
   *  where the name gets inserted. `null` means there is no token — and that IS
   *  the closed state. A separate "open" flag was the bug: it could be set by
   *  typing `@` and never unset by deleting it, so the band stayed pinned above
   *  the composer with the full roster (Desktop keeps the one state, §6.5). */
  const [picker, setPicker] = useState<{ query: string; start: number } | null>(null)
  const [transientHint, setTransientHint] = useState<string | null>(null)
  /** Own unanswered archive-only bubble opened for in-place re-address. */
  const [addressRow, setAddressRow] = useState<ChatMessageRow | null>(null)
  /** The panel menu behind the navbar action, and the panel it opened.
   *  Two states, not one: picking a row closes the menu and the panel owns
   *  the rest of the screen real estate a roster or a task list needs. */
  const [menuOpen, setMenuOpen] = useState(false)
  const [panel, setPanel] = useState<GroupPanelKind | null>(null)
  /** Files chosen with `+`, waiting on the session's `files/` dir. Local to
   *  this composer (Desktop's `GroupChatPanel` keeps them the same way): an
   *  upload that never became a message has no business outliving the screen. */
  const uploadOne = useCallback(
    (file: File, onProgress: (sent: number) => void, signal: AbortSignal) =>
      activeGroupId
        ? uploadChatAttachment(activeGroupId, file, onProgress, signal)
        : Promise.reject(new Error('no active group')),
    [activeGroupId],
  )
  const { uploads, addFiles, remove: removeUpload, readyIds, clear: clearUploads } =
    useComposerUploads(uploadOne)
  const [viewing, setViewing] = useState<ChatAttachment | null>(null)
  const containerRef = useRef<HTMLDivElement | null>(null)
  const textareaRef = useRef<HTMLTextAreaElement | null>(null)

  useEffect(() => {
    if (activeGroupId) void useChatSessionStore.getState().openGroup(activeGroupId)
  }, [activeGroupId])

  /* ── participant naming ───────────────────────────────────────────── */

  const nameOf = useCallback(
    (id: string): ParticipantWho => {
      const agent = agents.find((a) => a.id === id)
      if (agent) {
        return {
          name: agent.name || id,
          isAgent: true,
          avatarUrl: agent.avatar ? `${baseUrl}/api/agents/${encodeURIComponent(id)}/avatar-file?path=${encodeURIComponent(agent.avatar)}` : null,
          builtinAvatarId: agent.icon ?? null,
        }
      }
      if (me && id === me.user_id) {
        return {
          name: me.display_name || me.username || id.slice(0, 8),
          isAgent: false,
          avatarUrl: me.avatar ? `${baseUrl}/api/users/${encodeURIComponent(id)}/avatar-file?path=${encodeURIComponent(me.avatar)}` : null,
          builtinAvatarId: me.builtin_avatar ?? null,
        }
      }
      const user = users.find((u) => u.id === id)
      if (user) {
        return {
          name: user.display_name || id.slice(0, 8),
          isAgent: false,
          avatarUrl: user.avatar ? `${baseUrl}/api/users/${encodeURIComponent(id)}/avatar-file?path=${encodeURIComponent(user.avatar)}` : null,
          builtinAvatarId: user.builtin_avatar ?? null,
        }
      }
      return { name: id.slice(0, 8), isAgent: false, avatarUrl: null, builtinAvatarId: null }
    },
    [agents, users, me, baseUrl],
  )

  const participantAvatar = useCallback(
    (id: string): ReactNode => {
      const who = nameOf(id)
      const picked = pickIconId(who.name)
      const fallbackSrc =
        (who.builtinAvatarId && BUILTIN_ICONS[who.builtinAvatarId]) || BUILTIN_ICONS[picked ?? '']
      const fallbackEl = fallbackSrc ? <img src={fallbackSrc} alt="" /> : <span>{who.name.charAt(0)}</span>
      if (who.avatarUrl) return <AuthImage src={who.avatarUrl} fallback={fallbackEl} />
      return fallbackEl
    },
    [nameOf],
  )

  /* ── mention candidates ───────────────────────────────────────────── */

  /** The roster minus me. `identity` tags the entry when the server carried
   *  it; an untagged id is resolved against the local registry (same rule as
   *  Desktop's picker). */
  const candidates = useMemo<MentionCandidate[]>(() => {
    if (!group?.participants) return []
    return group.participants
      .filter((p) => p.id !== me?.user_id)
      .map((p) => {
        const who = nameOf(p.id)
        return { id: p.id, name: who.name, isAgent: p.identity ? p.identity === 'agent' : who.isAgent }
      })
      .filter((p) => p.name)
  }, [group, me, nameOf])

  /** Only agents become delivery targets (design 27 §5.3.1). */
  const agentParticipants = useMemo(() => candidates.filter((c) => c.isAgent), [candidates])

  const pickerRows = useMemo(
    () => filterMentionCandidates(candidates, picker?.query ?? ''),
    [candidates, picker],
  )

  /* ── the window ───────────────────────────────────────────────────── */

  const rows = useMemo(() => (win ? [...win.older, ...win.tail] : []), [win])
  // The turn header's face: a claim naming exactly ONE agent this device can
  // resolve wears that agent's name; anything else keeps the centered line
  // (ADR-106 revision 2026-11-08 — the same rule the 1:1 surface applies).
  const turnHeaderId: string | null = (() => {
    const ids = inflightTurn?.responders ?? []
    if (ids.length !== 1) return null
    const who = nameOf(ids[0]!)
    return who.isAgent ? ids[0]! : null
  })()
  // ADR-135 D22: one chat host per agent that spoke. The status word reads the
  // answering agent's host when there IS one agent to name — a fan-out keeps
  // the claim-driven line it already had (the group rule is not narrowed here).
  const hostMap = useChatHostSessionMap(agentParticipants.map((c) => c.id), activeGroupId ?? undefined)
  const hostFact = useChatHostStatus(turnHeaderId ?? undefined, turnHeaderId ? hostMap[turnHeaderId] : null)
  const { turnLive, running, working } = hostTurnState(
    turnInflight(rows, inflightTurn),
    hostFact,
    sending,
  )

  useEffect(() => {
    if (!activeGroupId || !inflightTurn) return
    if (turnInflight(rows, inflightTurn)) return
    useChatSessionStore.getState().settleTurn(activeGroupId, inflightTurn.messageId)
  }, [rows, inflightTurn, activeGroupId])

  const layout = useMemo(() => buildTranscriptItems(rows, rowKeyOf), [rows])
  const items = layout.items
  // Every run round's block read in ONE batched hook: the bubbles need it for
  // their state word, the dock for any round parked on a decision (ADR-135 D25).
  const runRefs = useMemo(
    () => items.flatMap((i) => (i.kind === 'run' ? i.rounds.map((r) => r.ref) : [])),
    [items],
  )
  const entries = useChatBlocks(activeGroupId ?? '', runRefs)
  const dockedCard = useMemo(() => activeRoundCard(items, entries), [items, entries])
  // ADR-135 D25: each member's host log proves its own delegations; they are
  // bucketed under the chat row that opened the turn, after the fold, so a run
  // bubble keeps its own narration and no delegation is drawn twice.
  const execEvents = useChatExecuteEvents(hostMap)
  const eventGroups = useMemo(() => groupEventsByRow(items, execEvents), [items, execEvents])
  const { ref: scrollRef, stickNow, atBottom } = useStickToBottom([rows.length, activeGroupId], activeGroupId, () => {
    if (activeGroupId) void useChatSessionStore.getState().loadOlder(activeGroupId)
  })

  // messageId → sender, for the `→` chip on an echo row (the row that answers
  // a round takes its counterparty from the row it continues).
  const senderById = useMemo(() => {
    const m = new Map<string, string>()
    for (const r of rows) if (r.meta?.message_id) m.set(r.meta.message_id, r.from)
    return m
  }, [rows])

  /* ── the write path ───────────────────────────────────────────────── */

  /** The one send entry of this surface. `targets` are the mentioned agents
   *  the text still carries; an empty list archives the row (re-address later). */
  const deliver = (
    text: string,
    opts: {
      inReplyTo?: string
      attachmentIds?: string[]
      address?: ChatAddress
      /** The level-1 reply's addressed row, as the window has it (`null` =
       *  not loaded — an unresolved fact, not an absent one). */
      repliedRow?: ChatMessageRow | null
      /** One-step send: take effect now and abort the running turn. */
      interrupt?: boolean
    } = {},
  ) => {
    if (!activeGroupId) return
    const targets = opts.inReplyTo
      ? []
      : resolveMentions(text, agentParticipants)
    const responders = resolveExpectedResponders({
      mentions: targets,
      repliedRow: opts.inReplyTo ? opts.repliedRow : undefined,
    })
    setDraft('')
    setReplyTo(null)
    setPicker(null)
    // The tray belongs to the utterance that just went out (the store clears
    // the reference chips the same way) — but only that one: a reply that
    // carried nothing leaves the pending files where they were.
    if (opts.attachmentIds?.length) clearUploads()
    stickNow()
    void useChatSessionStore
      .getState()
      .sendGroupText(
        activeGroupId,
        text,
        targets,
        opts.inReplyTo,
        opts.attachmentIds,
        opts.address,
        responders,
        opts.interrupt,
      )
  }

  /** What the send button and the send entry agree on: a sentence, an
   *  attached file or a document reference is content — any one of them. */
  const canSend =
    !!activeGroupId &&
    (!!draft.trim() || hasPendingRefs || readyIds().length > 0)

  const send = () => {
    const text = draft.trim()
    const attachmentIds = readyIds()
    // Desktop's rule: a running turn does not lock the composer — the message
    // goes out with `interrupt` and aborts the run it lands on. Only the POST
    // already in flight (or an empty composer) is a no-op.
    if (!canSend || sending) return
    // ADR-135 D27 retired the second level of the `@`: a mention is a name, a
    // reply is a round, and nothing else about the draft is an address.
    const repliedRow = replyTo
      ? rows.find((r) => r.meta?.message_id === replyTo.id) ?? null
      : undefined
    deliver(text, {
      inReplyTo: replyTo?.id,
      repliedRow,
      ...(attachmentIds.length > 0 ? { attachmentIds } : {}),
      ...(working ? { interrupt: true } : {}),
    })
  }

  /** Whose host a Stop would hit: the claim names the responder, and that
   *  agent's own host session is what is running (ADR-135 D22). */
  const stopHost = (turnHeaderId && hostMap[turnHeaderId]) || null

  /** Desktop's Stop circle. The group has one host per agent, and the claim
   *  names who it is waiting on — that agent's host is what gets stopped. */
  const stop = () => {
    if (!turnHeaderId || !stopHost) return
    void useChatSessionStore.getState().stopTurn(turnHeaderId, stopHost, activeGroupId ?? undefined)
  }

  const button = composerButtonState(
    {
      // `running`, not `working`: the POST this device has in flight is not a
      // turn yet, so the circle must not offer Stop over it. And a Stop needs
      // a session to stop — an unresolved host means the circle stays Send.
      live: stopHost ? running : false,
      hasDraft: draft.trim().length > 0 || hasPendingRefs || readyIds().length > 0,
      blocked: sending || uploads.some((u) => u.status === 'uploading'),
    },
    { send, stop },
  )

  /** Agents still available to re-address the open sheet's row (not already
   *  in its `meta.mentions`). */
  const addressCandidates = useMemo(() => {
    if (!addressRow) return []
    const already = new Set(addressRow.meta?.mentions ?? [])
    return agentParticipants.filter((p) => !already.has(p.id))
  }, [addressRow, agentParticipants])

  const openAddressSheet = useCallback(
    (row: ChatMessageRow) => {
      const already = new Set(row.meta?.mentions ?? [])
      if (!agentParticipants.some((p) => !already.has(p.id))) return
      setAddressRow(row)
    },
    [agentParticipants],
  )

  const pickAddressTarget = useCallback(
    (targetId: string) => {
      if (!activeGroupId || !addressRow) return
      const messageId = addressRow.meta?.message_id ?? ''
      setAddressRow(null)
      void useChatSessionStore
        .getState()
        .addressGroupMessage(activeGroupId, messageId, [targetId])
        .then((ok) => {
          if (!ok) setTransientHint(tr('转交失败'))
        })
    },
    [activeGroupId, addressRow],
  )

  /** Answering an addressing card: re-deliver the human's OWN words, now
   *  addressed, and make sure the card's author is among the targets (the
   *  original message may have named nobody). */
  const answerCard = async (card: ChatMessageRow, choice: CardChoice) => {
    const cardId = card.meta?.message_id
    if (!cardId || !activeGroupId) return
    const lookup = await fetchCardAnswer(activeGroupId, cardId)
    if (!lookup.ok) {
      if (lookup.reason === 'gone') setTransientHint(tr('这张卡片已无法回答'))
      return
    }
    const answer = answerWithChoice(lookup.facts, choice)
    if (!answer) return
    const targets = resolveMentions(answer.text, agentParticipants)
    if (!targets.includes(answer.agentId)) targets.push(answer.agentId)
    setDraft('')
    setReplyTo(null)
    stickNow()
    void useChatSessionStore
      .getState()
      .sendGroupText(
        activeGroupId,
        answer.text,
        targets,
        undefined,
        answer.attachmentIds,
        groupCardAddress(answer),
        resolveExpectedResponders({ mentions: targets }),
      )
  }

  /** A `pause` card's continue: address the composer at that round. */
  const replyToRound = (rowId: string, quote: string) => {
    setReplyTo({ id: rowId, quote })
  }

  const handleLocateRef = (execSessionId: string) => {
    const scope = containerRef.current
    if (!scope || !execSessionId) {
      setTransientHint(tr('任务块不在已加载历史'))
      return
    }
    const el = scope.querySelector<HTMLElement>(`[data-session$="|${execSessionId}"]`)
    if (!el) {
      setTransientHint(tr('任务块不在已加载历史'))
      return
    }
    el.scrollIntoView({ behavior: 'smooth', block: 'center' })
  }

  useEffect(() => {
    if (!transientHint) return
    const id = setTimeout(() => setTransientHint(null), 2600)
    return () => clearTimeout(id)
  }, [transientHint])

  const openExec = (instanceId: string, execSid: string) => {
    if (!instanceId || !execSid) return
    void useChatStore.getState().openSession(instanceId, execSid).then(() => push('chat/detail'))
  }

  /* ── composer: the `@` picker ─────────────────────────────────────── */

  /* Typing `@` is the only trigger (the composer's left button is the `+`
   * menu now, same as the 1:1 surface): an explicit button and the typed
   * token would be two ways to open one sheet, and the caret is what decides
   * where the mention lands. */
  const syncMention = (value: string, caret: number) => {
    setPicker(detectMention(value, caret))
  }

  const pickCandidate = (c: MentionCandidate) => {
    const ta = textareaRef.current
    const caret = ta?.selectionStart ?? draft.length
    const start = picker?.start ?? caret
    const next = applyMention(draft, caret, start, c.name)
    setDraft(next.value)
    setPicker(null)
    requestAnimationFrame(() => {
      ta?.focus()
      ta?.setSelectionRange(next.caret, next.caret)
    })
  }

  if (!activeGroupId) {
    return (
      <EdgeSwipe onBack={() => pop()}>
        <div className="screen">
          <NavBar onBack={() => pop()} title={tr('群聊')} />
          <div className="empty-state">{tr('未选择群聊，请返回重试')}</div>
        </div>
      </EdgeSwipe>
    )
  }

  return (
    <EdgeSwipe onBack={() => pop()}>
      <div className="screen">
        <NavBar
          onBack={() => pop()}
          title={group?.title ?? tr('群聊')}
          action={{
            icon: <Ellipsis {...NAV_GLYPH} aria-hidden />,
            label: tr('群面板'),
            onClick: () => setMenuOpen(true),
          }}
        />

        {!group ? <Banner tone="info">{tr('群聊信息加载中…')}</Banner> : null}

        <div
          className="scroll scroll-chat"
          ref={(el) => {
            containerRef.current = el
            if (typeof scrollRef === 'function') scrollRef(el)
          }}
        >
          {win?.loadingOlder ? <div className="time-sep">{tr('载入更早消息…')}</div> : null}
          {/* "no rows" is two facts — the transcript is empty, or the first page
              is still in flight. The 1:1 surface splits them on `loaded`; the
              group surface owes the same answer, or an offline open reads as an
              empty group. */}
          {!win?.loaded ? <div className="empty-state">{tr('载入中…')}</div> : null}
          {win?.loaded && rows.length === 0 ? (
            <div className="empty-state">{tr('还没有消息，发一条开始群聊')}</div>
          ) : null}
          {items.map((item, i) => {
            const row = itemOf(item)
            const prev = i > 0 ? itemOf(items[i - 1]!) : null
            const sep = prev ? daySeparator(prev.ts, row.ts) ?? timeGapSeparator(prev.ts, row.ts) : null
            return (
              <Fragment key={rowKeyOf(row)}>
                {sep ? <div className="time-sep">{sep}</div> : null}
                <GroupItemView
                  item={item}
                  entries={entries}
                  chatSessionId={activeGroupId}
                  meId={me?.user_id ?? ''}
                  nameOf={nameOf}
                  avatarOf={participantAvatar}
                  senderById={senderById}
                  onJumpToExec={openExec}
                  onChooseCard={
                    item.kind === 'row' && mayAnswerCard(item.row, me?.user_id ?? '')
                      ? answerCard
                      : undefined
                  }
                  onOpenAttachment={setViewing}
                  onLocateRef={handleLocateRef}
                  onAddress={openAddressSheet}
                />
                {(eventGroups.get(item) ?? NO_GROUPS).map((g) => (
                  <ChatExecuteEventBubble
                    key={`exec-event-${g.key}`}
                    group={g}
                    showHeaderAvatar={participantAvatar(g.agentId)}
                    agentName={nameOf(g.agentId).name}
                    onOpen={openExec}
                  />
                ))}
              </Fragment>
            )
          })}
          {working ? (
            turnLive && turnHeaderId ? (
              <div className="chat-turn-header" role="status">
                <div className="msg-avatar">{participantAvatar(turnHeaderId)}</div>
                <div className="msg-sender">
                  <span className="msg-sender-name">{nameOf(turnHeaderId).name}</span>
                  <span className="chat-turn-header-status">{tr('正在处理…')}</span>
                </div>
              </div>
            ) : (
              <div className="chat-notice">
                <span className="chat-notice-pill">{tr('正在处理…')}</span>
              </div>
            )
          ) : null}
          {atBottom === false && rows.length > 0 ? (
            <button type="button" className="chat-scroll-pill" onClick={stickNow} aria-label={tr('回到底部')}>
              <ChevronsDown size={20} aria-hidden />
            </button>
          ) : null}
        </div>

        {replyTo ? (
          <div className="composer-chips">
            <span className="composer-chip">
              <span className="composer-chip-text">{tr('回复 {{quote}}', { quote: replyTo.quote.slice(0, 30) })}</span>
              <button type="button" className="composer-chip-clear" onClick={() => setReplyTo(null)} aria-label={tr('取消回复')}>
                ×
              </button>
            </span>
          </div>
        ) : null}

        {transientHint ? <div className="composer-locate-hint" role="status">{transientHint}</div> : null}

        {/* ADR-135 D25 N3: the round's pending decision, docked above the
            composer — the bubble that named the run may be far up the scroll. */}
        <RoundCardDock
          docked={dockedCard}
          chatSessionId={activeGroupId}
          onReplyToRound={replyToRound}
        />

        {picker && pickerRows.length > 0 ? (
          <div className="group-mention-picker" role="listbox" aria-label={tr('选择提及对象')}>
            {pickerRows.map((c) => (
              <button key={c.id} type="button" role="option" aria-selected="false" className="group-mention-row" onClick={() => pickCandidate(c)}>
                <span className="group-mention-avatar">{participantAvatar(c.id)}</span>
                <span className="group-mention-name">{c.name}</span>
                {c.isAgent ? <span className="group-mention-tag">Agent</span> : null}
              </button>
            ))}
          </div>
        ) : null}

        <Composer
          value={draft}
          placeholder={tr('发送消息（@ 提及成员）')}
          disabled={!activeGroupId}
          textareaRef={textareaRef}
          onChange={(value, caret) => {
            setDraft(value)
            syncMention(value, caret)
          }}
          leading={
            <ComposerPlus
              label={tr('添加')}
              disabled={!activeGroupId}
              onPick={(files) => addFiles(files)}
            />
          }
          button={button}
        />

        <ComposerUploadChips items={uploads} onRemove={removeUpload} />
        {activeGroupId ? <AttachedRefChips chatSessionId={activeGroupId} /> : null}

        {menuOpen ? (
          <GroupPanelMenu
            title={group?.title ?? tr('群聊')}
            panels={group ? groupPanelsFor(group) : ['members']}
            onPick={(kind) => {
              setMenuOpen(false)
              setPanel(kind)
            }}
            onClose={() => setMenuOpen(false)}
          />
        ) : null}

        {panel === 'members' ? (
          <GroupMembersSheet
            rows={(group?.participants ?? []).map((p): GroupMemberRow => {
              const who = nameOf(p.id)
              return {
                id: p.id,
                name: who.name,
                isAgent: who.isAgent,
                isMe: p.id === me?.user_id,
                avatar: participantAvatar(p.id),
              }
            })}
            loading={!group}
            onClose={() => setPanel(null)}
          />
        ) : null}

        {panel === 'docs' && activeGroupId ? (
          <GroupDocsSheet chatSessionId={activeGroupId} onClose={() => setPanel(null)} />
        ) : null}

        {panel === 'tasks' && group?.project_id ? (
          <GroupTasksSheet
            projectId={group.project_id}
            chatSessionId={activeGroupId}
            onClose={() => setPanel(null)}
            onOpenExec={(target) => openExec(target.agentInstanceId, target.execSessionId)}
          />
        ) : null}

        {panel === 'workflow' && group?.project_id ? (
          <GroupWorkflowSheet workflowId={group.project_id} onClose={() => setPanel(null)} />
        ) : null}

        <Sheet
          open={!!addressRow}
          onClose={() => setAddressRow(null)}
          title={tr('转交给 Bot')}
          className="sheet-chat"
        >
          {addressCandidates.map((p) => (
            <button
              key={p.id}
              type="button"
              className="group-mention-row"
              onClick={() => pickAddressTarget(p.id)}
            >
              <span className="group-mention-avatar">{participantAvatar(p.id)}</span>
              <span className="group-mention-name">{tr('转交给 {{name}}', { name: p.name })}</span>
            </button>
          ))}
        </Sheet>

        {viewing ? (
          <AttachmentViewer source={chatSessionSource(activeGroupId)} attachment={viewing} onClose={() => setViewing(null)} />
        ) : null}
      </div>
    </EdgeSwipe>
  )
}

/* ------------------------------------------------------------------ */
/* Row rendering — the multi-party transcript                          */
/* ------------------------------------------------------------------ */

interface GroupRowProps {
  row: ChatMessageRow
  chatSessionId: string
  meId: string
  nameOf: (id: string) => ParticipantWho
  avatarOf: (id: string) => ReactNode
  senderById: Map<string, string>
  onJumpToExec: (agentInstanceId: string, execSid: string) => void
  onChooseCard?: (card: ChatMessageRow, choice: CardChoice) => void
  onOpenAttachment: (attachment: ChatAttachment) => void
  onLocateRef?: (sessionId: string) => void
  /** Own unanswered `user_message` → open the re-address Sheet. */
  onAddress?: (row: ChatMessageRow) => void
}

/** Long-press (~450 ms) without a move, for phones that never fire contextmenu. */
function useLongPress(onFire: (() => void) | undefined) {
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const clear = useCallback(() => {
    if (timer.current !== null) {
      clearTimeout(timer.current)
      timer.current = null
    }
  }, [])
  const onPointerDown = useCallback(() => {
    if (!onFire) return
    clear()
    timer.current = setTimeout(() => {
      timer.current = null
      onFire()
    }, 450)
  }, [clear, onFire])
  return {
    onPointerDown,
    onPointerMove: clear,
    onPointerUp: clear,
    onPointerCancel: clear,
    onPointerLeave: clear,
  }
}

function GroupRowView(props: GroupRowProps) {
  const {
    row,
    meId,
    nameOf,
    avatarOf,
    senderById,
    onChooseCard,
    onOpenAttachment,
    onLocateRef,
    onAddress,
    chatSessionId,
  } = props

  const isSelf = row.from === meId
  const canAddress =
    !!onAddress &&
    isSelf &&
    row.kind === 'user_message' &&
    !row.delivery?.answered
  const longPress = useLongPress(canAddress ? () => onAddress(row) : undefined)

  if (row.kind === 'execution_round') {
    return (
      <div className="chat-notice">
        <span className="chat-notice-pill">{tr('本轮执行已不可用')}</span>
      </div>
    )
  }

  if (row.kind === 'system_notice') {
    const noticeType = row.meta?.notice_type
    const choose =
      (noticeType === 'session_choice' || noticeType === 'confirm_continue') && onChooseCard
        ? (choice: CardChoice) => onChooseCard(row, choice)
        : undefined
    return <ChatNoticeRow row={row} onChoose={choose} />
  }

  if (row.kind === 'interaction_request') return null

  if (row.kind === 'user_message' || row.kind === 'agent_message') {
    const who = nameOf(row.from)
    // Who this row is addressed to: the mentions the sender named, the `to`
    // the write carried, or — for an echo answering a row — that row's
    // sender. Empty = the row carries no address, no chip.
    const triggerFrom = row.meta?.in_reply_to ? senderById.get(row.meta.in_reply_to) : undefined
    const toTargets = rowToTargets(row, triggerFrom)
    return (
      <div className={`msg-group${isSelf ? ' msg-group-self' : ' msg-group-peer'}`}>
        <div className="msg-header">
          <div className="msg-avatar">{avatarOf(row.from)}</div>
          <div className="msg-sender">
            <span className="msg-sender-name">{who.name}</span>
          </div>
        </div>
        <div className="msg-stack">
          {toTargets.length > 0 ? (
            <div className="chat-ref-chips">
              {toTargets.map((id) => (
                <span key={id} className="chat-ref-chip">
                  <ArrowTo />
                  <span className="chat-ref-chip-text">{nameOf(id).name}</span>
                </span>
              ))}
            </div>
          ) : null}
          {/* Desktop's grammar: the attachments are a ROW above the bubble, not
              content inside it (a photo in a speech bubble reads as a caption
              and cannot be zoomed). */}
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
          <div
            className={`bubble${isSelf ? ' bubble-self' : ' bubble-peer'}`}
            onContextMenu={
              canAddress
                ? (e) => {
                    e.preventDefault()
                    onAddress(row)
                  }
                : undefined
            }
            {...(canAddress ? longPress : {})}
          >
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
            {row.meta?.exec_attachments && row.meta.exec_attachments.length > 0 ? (
              <div className="chat-attachments">
                {row.meta.exec_attachments.map((l, i) => (
                  <span key={`exec-${i}-${l.filename}`} className="chat-attachment-chip chat-attachment-label">
                    {l.filename}
                  </span>
                ))}
              </div>
            ) : null}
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
            {row.delivery?.alert ? (
              <DeliveryAlertLine alert={row.delivery.alert} align={isSelf ? 'end' : 'start'} />
            ) : null}
          </div>
          ) : null}
        </div>
      </div>
    )
  }

  return (
    <div className="chat-notice">
      <span className="chat-notice-pill">{row.body}</span>
    </div>
  )
}

/** The `→` glyph of the addressed-to chip, kept inline so the chip reads
 *  "to 名字" without pulling another icon import into the row. */
function ArrowTo() {
  return <span aria-hidden style={{ fontSize: 11, lineHeight: 1 }}>→</span>
}

interface GroupItemProps extends Omit<GroupRowProps, 'row'> {
  item: TranscriptItem
  /** Every run round's block read — the bubble's state word and latest answer. */
  entries: Record<string, ChatBlockEntry | undefined>
}

export function GroupItemView({ item, entries, ...rowProps }: GroupItemProps) {
  if (item.kind === 'run') {
    const who = rowProps.nameOf(item.instanceId)
    return (
      <ChatRunBubble
        block={item}
        entries={entries}
        showHeader
        showHeaderAvatar={rowProps.avatarOf(item.instanceId)}
        agentName={who.name}
        onOpen={rowProps.onJumpToExec}
      />
    )
  }
  return <GroupRowView {...rowProps} row={item.row} />
}
