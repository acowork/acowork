/**
 * Chat detail — the busiest screen in the app, and the one carrying the
 * two invariants that are easiest to get wrong.
 *
 * 1. MULTI-SESSION (ADR-086). An agent has many sessions and the user
 *    switches between them constantly, so the switcher is the navigation
 *    bar TITLE, not a tab strip: a horizontal tab bar cannot fit on a
 *    390pt screen once real session titles are shown, and it is not the
 *    IM idiom. Tapping the title opens an Action Sheet listing every
 *    session.
 *
 * 2. READ-ONLY (ADR-076 §决策 4). `can_write === false` renders a banner,
 *    removes the composer, and disables the visibility control — the
 *    control stays visible and disabled rather than disappearing, so the
 *    user can see the session is shared and understand why they cannot
 *    post. The permission is never re-derived from `visibility`.
 *
 * 3. FOREGROUND POLLING (v1.1 §8). The screen owns the poll loop's
 *    lifetime: start on mount / session switch, stop on unmount. Only the
 *    session on screen is ever polled; results appear as complete messages
 *    when the session returns to idle — no streaming, ever, in v1.
 */

import { t as tr } from '../../i18n'
import { Fragment, useCallback, useEffect, useState, type ReactNode } from 'react'
import { Ellipsis, Settings2, Brain, Briefcase, Sparkles, Cpu, ChevronRight, Wrench, Image as ImageIcon, Check } from 'lucide-react'
import { useAgentStore } from '../../stores/agentStore'
import { isActiveStatus, useChatStore } from '../../stores/chatStore'
import { useNavStore } from '../../stores/navStore'
import { useAuthStore } from '../../stores/authStore'
import { useSessionReadOnly } from '../../lib/session-write-access'
import { setSessionVisibility, stopSession, fetchWorkspaces, attachWorkspace, type WorkspaceEntry, listKeys, fetchProviderModels, fetchSkills, patchSessionConfig, fetchSessionConfig, type VaultKeyEntry, type ProviderModel, type SkillEntry, type SessionConfigSnapshot } from '../../lib/api'
import { useForegroundRefresh } from '../../lib/foreground'
import { useStickToBottom } from '../../lib/stickToBottom'
import { Banner, ListRow, Sheet } from '../../components/ui'
import { Composer } from '../../components/Composer'
import { composerButtonState } from '../../lib/composerButton'
import { NavBar, NAV_GLYPH } from '../../components/NavBar'
import { Bubble } from '../../components/Bubble'
import { ExploreBlock } from '../../components/ExploreBlock'
import { AuthImage } from '../../components/AuthImage'
import { BUILTIN_ICONS, BUILTIN_ICON_IDS } from '../../lib/builtinIcons'
import { daySeparator, timeGapSeparator } from '../../lib/time'
import { AgentDrawer } from './AgentDrawer'
import { EdgeSwipe } from '../../components/EdgeSwipe'
import { WorkerBubble, workerStateWord } from '../../components/WorkerBubble'
import { parseInProcessSubagentResult, parseSubagentTargetFromCall } from '../../lib/subagentCalls'
import { NO_SUBAGENTS, useSubagentCapsuleStore } from '../../stores/subagentCapsuleStore'
import type { ChatMessage, ExploreStubMeta, LiveStatus } from '../../lib/types'

/** Deterministic builtin icon picker (same algorithm as ChatListScreen). */
function pickIconId(seed: string): string | null {
  if (BUILTIN_ICON_IDS.length === 0 || !seed) return null
  let h = 0
  for (let i = 0; i < seed.length; i++) h = (seed.charCodeAt(i) + (h << 5) - h) | 0
  return BUILTIN_ICON_IDS[Math.abs(h) % BUILTIN_ICON_IDS.length] ?? null
}

/**
 * Fold consecutive tool_call / tool_result / thought messages into groups.
 *
 * An `explore_stub` row (t-01412679) is already a whole run — the Runtime
 * folded it — so it becomes its own explore item carrying its metadata, and
 * its rows are read on first expand. Stub and raw rows never describe the same
 * run: the newest page leaves its trailing run raw, and everything before it
 * arrives stubbed.
 */
export type RenderItem =
  | { type: 'msg'; msg: ChatMessage }
  | { type: 'explore'; items: ChatMessage[]; stub?: ExploreStubMeta; stubId?: string }
  | { type: 'worker'; call: ChatMessage; result?: ChatMessage; name: string }
export function foldToolCalls(messages: ChatMessage[]): RenderItem[] {
  const out: RenderItem[] = []
  let toolBuffer: ChatMessage[] = []
  const isProcess = (t: string | undefined) =>
    t === 'tool_call' || t === 'tool_result' || t === 'thought'
  const flush = () => {
    if (toolBuffer.length > 0) {
      out.push({ type: 'explore', items: toolBuffer })
    }
    toolBuffer = []
  }
  // ADR-135 §9 (D25): a `intent_send` to a specialist is a DELEGATION, not a
  // step of this run — it keeps its own bubble, so its call and its receipt
  // leave the explore fold. Pairing is by toolCallId, the same key
  // `ExploreBlock` pairs on.
  const resultsById = new Map<string, ChatMessage>()
  for (const m of messages) {
    const p = (m.payload ?? {}) as { type?: string; toolCallId?: string }
    if (p.type === 'tool_result' && p.toolCallId) resultsById.set(p.toolCallId, m)
  }
  const workers = new Map<string, { call: ChatMessage; result?: ChatMessage; name: string }>()
  const claimedResults = new Set<string>()
  for (const m of messages) {
    const p = (m.payload ?? {}) as { type?: string; name?: string; toolCallId?: string }
    if (p.type !== 'tool_call' || p.name !== 'intent_send' || !p.toolCallId) continue
    const target = parseSubagentTargetFromCall(m.content ?? '')
    if (!target) continue
    const result = resultsById.get(p.toolCallId)
    if (result) claimedResults.add(result.id)
    workers.set(m.id, { call: m, result, name: target })
  }
  for (const m of messages) {
    const payload = (m.payload ?? {}) as { type?: string }
    const worker = workers.get(m.id)
    if (worker) {
      flush()
      out.push({ type: 'worker', ...worker })
    } else if (claimedResults.has(m.id)) {
      // The worker's own receipt — drawn by its bubble, never as a step.
      continue
    } else if (m.exploreStub) {
      flush()
      // The stub ROW itself stays in `items` as the block's one entry: it is
      // the block's identity (key, timestamp, ordering) and it renders nothing
      // of its own — the header comes from `stub`, the rows from `details`.
      out.push({ type: 'explore', items: [m], stub: m.exploreStub, stubId: m.id })
    } else if (isProcess(payload.type)) {
      toolBuffer.push(m)
    } else {
      flush()
      out.push({ type: 'msg', msg: m })
    }
  }
  flush()
  return out
}

/** The message an item leads with — a worker delegation leads with its call. */
function itemFirst(it: RenderItem): ChatMessage {
  return it.type === 'msg' ? it.msg : it.type === 'worker' ? it.call : it.items[0]!
}

/** The message an item ends on — a worker delegation with its receipt. */
function itemLast(it: RenderItem): ChatMessage {
  return it.type === 'msg'
    ? it.msg
    : it.type === 'worker'
      ? (it.result ?? it.call)
      : it.items[it.items.length - 1]!
}

/** Stable render key for one folded item. */
function itemKey(it: RenderItem): string {
  return it.type === 'msg'
    ? it.msg.id
    : it.type === 'worker'
      ? `worker-${it.call.id}`
      : `explore-${it.items[0]!.id}`
}

/** §8: one status line, not a token stream. */
function statusText(s: LiveStatus): string {
  switch (s.status) {
    case 'llm_awaiting_first_chunk':
      return tr('正在思考…')
    case 'thinking':
      return tr('正在思考…')
    case 'llm_streaming':
      return tr('正在生成回复…')
    case 'tool_executing':
      return tr('正在执行工具…')
    case 'waiting_approval':
      return tr('等待审批：工具执行')
    case 'paused':
      return tr('已暂停 — 请在桌面端继续')
    case 'errored':
      return tr('出错：{{msg}}', { msg: (s as { detail?: { message?: string } }).detail?.message ?? tr('会话异常终止') })
    default:
      return ''
  }
}

export function ChatDetailScreen() {
  const agentId = useChatStore((s) => s.selectedAgentId)
  const state = useChatStore((s) => (agentId ? s.agentStates[agentId] : undefined))
  const openSession = useChatStore((s) => s.openSession)
  const createSession = useChatStore((s) => s.createSession)
  const startWatching = useChatStore((s) => s.startWatching)
  const stopWatching = useChatStore((s) => s.stopWatching)
  const sendMessage = useChatStore((s) => s.sendMessage)
  const loadEarlier = useChatStore((s) => s.loadEarlier)
  const fetchExploreDetail = useChatStore((s) => s.fetchExploreDetail)
  const decideApproval = useChatStore((s) => s.decideApproval)
  const answerQuestion = useChatStore((s) => s.answerQuestion)
  const pop = useNavStore((s) => s.pop)
  const push = useNavStore((s) => s.push)
  const deleteSession = useChatStore((s) => s.deleteSession)
  const loadMoreSessions = useAgentStore((s) => s.loadMoreSessions)
  const sessionsHasMore = useAgentStore((s) => (agentId ? s.sessionsHasMore[agentId] ?? true : true))

  const agent = useAgentStore((s) => (agentId ? s.agents[agentId]?.info : undefined))
  const sessions = useAgentStore((s) => (agentId ? s.agents[agentId]?.sessions : undefined)) ?? []
  const activeId = state?.activeSessionId ?? null
  const readOnly = useSessionReadOnly(agentId, activeId)
  // Worker sub-sessions of the session on screen: the delegation bubbles read
  // their live status off the fleet `session_state` fact, the `子会话` section
  // of the session switcher reads this list (ADR-135 D12).
  const sessionStatuses = useAgentStore((s) => (agentId ? s.sessionStatuses[agentId] : undefined))
  const notedSubagents = useSubagentCapsuleStore((s) => (activeId ? s.byParent[activeId] : undefined))
  const subagents = notedSubagents ?? NO_SUBAGENTS
  const noteSubagent = useSubagentCapsuleStore((s) => s.note)
  const openSubagentView = useSubagentCapsuleStore((s) => s.openView)
  const baseUrl = useAuthStore((s) => s.baseUrl)
  const me = useAuthStore((s) => s.me)

  // Build avatar nodes for bubbles
  const agentAvatar: ReactNode = (() => {
    if (!agent) return <span>{'?'}</span>
    const picked = pickIconId(agent.name)
    const fallbackSrc = (agent.icon && BUILTIN_ICONS[agent.icon]) ? BUILTIN_ICONS[agent.icon] : BUILTIN_ICONS[picked ?? '']
    const fallbackEl = fallbackSrc ? <img src={fallbackSrc} alt="" /> : <span>{agent.name.charAt(0)}</span>
    if (agent.avatar && agentId) {
      const url = `${baseUrl}/api/agents/${encodeURIComponent(agentId)}/avatar-file?path=${encodeURIComponent(agent.avatar)}`
      return <AuthImage src={url} fallback={fallbackEl} />
    }
    return fallbackEl
  })()
  const userAvatar: ReactNode = (() => {
    if (!me) return <span>{'?'}</span>
    const name = me.display_name || me.username
    const picked = pickIconId(name)
    const fallbackSrc = BUILTIN_ICONS[picked ?? '']
    const fallbackEl = fallbackSrc ? <img src={fallbackSrc} alt="" /> : <span>{name.charAt(0)}</span>
    if (me.avatar) {
      const url = `${baseUrl}/api/users/${encodeURIComponent(me.user_id)}/avatar-file?path=${encodeURIComponent(me.avatar)}`
      return <AuthImage src={url} fallback={fallbackEl} />
    }
    return fallbackEl
  })()

  const [switcherOpen, setSwitcherOpen] = useState(false)
  const [drawerOpen, setDrawerOpen] = useState(false)
  /** The session whose manage sheet is open — actions bind to it, not to the
   *  active one, so deleting row A never silently deletes the open row B. */
  const [manageId, setManageId] = useState<string | null>(null)
  const [draft, setDraft] = useState('')
  /** Composer settings sheet (model / reasoning / workspace / skill).
   *  `composerMenu` is the parent; one of `modelOpen | effortOpen |
   *  workspaceOpen | skillOpen` is the sub-sheet. Only one level is open
   *  at a time — picking a row on the parent swaps it for the sub. */
  const [composerMenu, setComposerMenu] = useState(false)
  const [modelOpen, setModelOpen] = useState(false)
  const [effortOpen, setEffortOpen] = useState(false)
  const [workspaceOpen, setWorkspaceOpen] = useState(false)
  const [skillOpen, setSkillOpen] = useState(false)
  /** Snapshot of the active session's effective config — backs the "current"
   *  badges on the model / effort / workspace rows so the picker is not a
   *  mystery box. Refreshed on session change and after every picker write. */
  const [configSnap, setConfigSnap] = useState<SessionConfigSnapshot | null>(null)
  // Workspace list, fetched once per agent — the parent menu's
  // "工作区选择" trail needs to render the *name* of the attached
  // workspace (`configSnap.workspace_id` is just an id, see api.ts
  // SessionConfigSnapshot). Keeping the list in the parent avoids
  // round-tripping the picked name up from the sub-sheet.
  const [workspaces, setWorkspaces] = useState<WorkspaceEntry[]>([])
  // Resolves `configSnap.workspace_id` to the human label the user
  // picked in the vault (`alias` first, then `path`, then the id as a
  // last resort). Used as the parent menu's "工作区选择" trail text so
  // the user sees the actual workspace name after attach, not the
  // bare "已附加".
  const attachedWorkspaceLabel = (() => {
    const id = configSnap?.workspace_id
    if (!id) return null
    const ws = workspaces.find((w) => w.id === id)
    return ws?.alias?.trim() || ws?.path || id
  })()
  /** The skill selected via the composer skill picker; rides the next
   *  message's `command` field and is cleared after send (desktop
   *  parity: clearActiveSkill in chatStore). Held in local state instead
   *  of the chat store because no other surface of the app needs to know. */
  const [activeSkill, setActiveSkill] = useState<SkillEntry | null>(null)
  const active = sessions.find((s) => s.session_id === activeId)
  // Follow rule: a refresh only scrolls to the bottom while the user is
  // already at it. A session switch (forceKey) re-pins, and so does a send
  // (`stickNow` below) — scrolling up must survive the 2 s snapshot poll.
  // Scrolling into the top band pages in earlier history (ADR-050
  // loadEarlier, the Desktop loadBefore equivalent); the store guards
  // re-entrancy and stops at offset 0.
  const { ref: scrollRef, stickNow } = useStickToBottom(
    [state?.messages.length, state?.status],
    activeId,
    () => {
      if (agentId) void loadEarlier(agentId)
    },
  )

  // §8 watch lifetime: exactly the foreground session, exactly while on screen.
  useEffect(() => {
    if (agentId && activeId) startWatching(agentId, activeId)
    return () => stopWatching()
  }, [agentId, activeId, startWatching, stopWatching])

  // Every worker delegation this transcript proves is remembered against the
  // session that made it, so the `子会话` section of the switcher can list a
  // child whose tool rows have since scrolled out of the loaded window.
  useEffect(() => {
    if (!activeId || !state?.messages.length) return
    for (const item of foldToolCalls(state.messages)) {
      if (item.type !== 'worker' || !item.result) continue
      const parsed = parseInProcessSubagentResult(item.result.content ?? '')
      if (!parsed?.sessionId) continue
      noteSubagent(activeId, {
        name: item.name,
        sessionId: parsed.sessionId,
        summary: parsed.reply,
      })
    }
  }, [activeId, state?.messages.length, noteSubagent])

  /** Open a child session read-only: the whole page, pushed on this tab's
   *  stack so the back gesture returns here (ADR-135 D12 U3). */
  const openChild = useCallback(
    (name: string, sessionId: string, summary: string) => {
      if (!agentId) return
      openSubagentView({ agentId, name, sessionId, summary })
      push('chat/subagent')
    },
    [agentId, openSubagentView, push],
  )

  // Pull the session's effective config whenever the active session
  // changes — the model / effort pickers badge "current" against this
  // snapshot so the user knows what they're switching from. A failure
  // (rare, ADR-087 access denied) is silent — the pickers still work,
  // they just lack the "current" label.
  useEffect(() => {
    if (!agentId || !activeId) {
      setConfigSnap(null)
      return
    }
    let alive = true
    fetchSessionConfig(agentId, activeId)
      .then((c) => { if (alive) setConfigSnap(c) })
      .catch(() => { if (alive) setConfigSnap(null) })
    return () => { alive = false }
  }, [agentId, activeId])

  // Workspace list mirrors the per-agent scope of `fetchWorkspaces`
  // (the server resolves it against the runtime's known workspaces, so
  // it never crosses agent boundaries). Refreshed on agent switch.
  useEffect(() => {
    if (!agentId) {
      setWorkspaces([])
      return
    }
    let alive = true
    fetchWorkspaces(agentId)
      .then((list) => { if (alive) setWorkspaces(list ?? []) })
      .catch(() => { if (alive) setWorkspaces([]) })
    return () => { alive = false }
  }, [agentId])

  // §11.3: iOS freezes timers in the background, so the data on screen is
  // simply old on return. Reload rather than waiting for the next tick — and
  // go through `openSession`, the one path that re-points the Runtime and
  // re-reads history atomically, instead of a partial refresh that could
  // leave the two halves out of step.
  useForegroundRefresh(
    useCallback(() => {
      if (!agentId) return
      void useAgentStore.getState().refreshSessions(agentId)
      if (activeId) void openSession(agentId, activeId)
    }, [agentId, activeId, openSession]),
  )

  const onBack = useCallback(() => {
    stopWatching()
    if (!pop()) return
  }, [pop, stopWatching])

  /** The turn the Runtime says is running on this session — the same fact
   *  the status line reads, so the line and the button can never disagree. */
  const live = isActiveStatus(state?.status ?? null)

  const send = async () => {
    const text = draft.trim()
    if (!text || !agentId || !activeId || readOnly) return
    stickNow()
    // The active skill (set via the composer skill picker) rides the next
    // message as `command`. Clear it after the send so the user has to
    // re-pick if they want the same skill on the next turn — desktop
    // parity (clearActiveSkill in chatStore). command="", not undefined,
    // so the wire field is sent explicitly even when no skill is active.
    const skillName = activeSkill?.name
    // One-step send (desktop's rule): a live turn does not lock the composer;
    // the message goes out with `interrupt` and aborts the run it lands on.
    const ok = await sendMessage(agentId, activeId, text, skillName, live)
    if (ok) {
      setDraft('')
      setActiveSkill(null)
    }
  }

  /** Desktop's Stop circle — this session is the only one it can be about. */
  const stop = () => {
    if (!agentId || !activeId) return
    void stopSession(agentId, activeId).catch((e: unknown) =>
      console.warn('[ChatDetailScreen] stop failed:', e),
    )
  }

  const button = composerButtonState(
    {
      // Before a session exists there is no turn to stop: the only thing the
      // circle can do is send the first message.
      live: activeId ? live : false,
      hasDraft: draft.trim().length > 0,
      // The POST already in flight: the draft is still in the box until it
      // answers, so an unblocked circle would send the same words twice.
      blocked: state?.pendingSend?.state === 'sending',
      readOnly,
    },
    { send: () => void (activeId ? send() : sendFirst()), stop },
  )

  const approvalRequestId =
    state?.status?.status === 'waiting_approval'
      ? state.status.detail?.request_id || state?.approvalDetail?.requestId
      : undefined
  const approval = state?.approvalDetail && approvalRequestId === state.approvalDetail.requestId ? state.approvalDetail : null
  const question = state?.question ?? null
  const [answerDraft, setAnswerDraft] = useState('')

  // No session yet (first open of a fresh agent): create on first send.
  const sendFirst = async () => {
    const text = draft.trim()
    if (!text || !agentId) return
    stickNow()
    const sid = await createSession(agentId)
    if (!sid) return
    const ok = await sendMessage(agentId, sid, text)
    if (ok) setDraft('')
  }

  return (
    <EdgeSwipe onBack={onBack} onDrawer={() => setDrawerOpen(true)}>
      <div className="screen">
        {/* Three balanced zones: back (left) · centered title · one trailing
            action. The action wears a "more" ellipsis, not a clock: its sheet
            holds 新建会话 plus the session list (an actions-and-history menu),
            and the Chat session screen behind it already owns the history
            glyph — two screens sharing one clock read as one destination. */}
        <NavBar
          className="navbar--chat"
          onBack={onBack}
          title={active?.title ?? agent?.name ?? tr('会话')}
          action={{
            icon: <Ellipsis {...NAV_GLYPH} aria-hidden />,
            label: tr('更多'),
            onClick: () => setSwitcherOpen(true),
          }}
        />

        {readOnly ? (
          <Banner tone="info">
            {tr('只读 · 来自 {{owner}} 的共享会话', { owner: active?.owner_id ?? tr('其他用户') })}
          </Banner>
        ) : null}

        <div className="scroll scroll-chat" ref={scrollRef}>
          {state?.isLoadingMore ? <div className="time-sep">{tr('载入更早消息…')}</div> : null}
          {state?.loading ? <div className="empty-state">{tr('载入中…')}</div> : null}
          {state?.loaded && state.messages.length === 0 && !isActiveStatus(state.status) ? (
            <div className="empty-state">{tr('还没有消息')}</div>
          ) : null}
          {state?.messages.length ? (() => {
            const folded = foldToolCalls(state.messages)
            const userName = me?.display_name || me?.username || tr('我')
            // Desktop cohesion: fold consecutive same-role items into one
            // "turn". The avatar + name/role header render ONCE per turn and
            // the turn's bubbles / explore blocks stack tightly inside it. A
            // role change, day change or >5-min gap breaks a turn (so the
            // avatar re-appears for the new turn).
            type Turn = { isUser: boolean; items: RenderItem[]; firstTs: number; prevTs: number | null; key: string }
            const turns: Turn[] = []
            folded.forEach((item, i) => {
              const firstMsg = itemFirst(item)
              const isUser = firstMsg.role === 'user'
              const prevMsg = i > 0 ? itemLast(folded[i - 1]!) : null
              const prevTs = prevMsg ? prevMsg.created_at : null
              const breakHere = !prevMsg
                || prevMsg.role !== firstMsg.role
                || !!daySeparator(prevTs, firstMsg.created_at)
                || !!timeGapSeparator(prevTs, firstMsg.created_at)
              if (!breakHere) {
                turns[turns.length - 1]!.items.push(item)
              } else {
                turns.push({
                  isUser,
                  items: [item],
                  firstTs: firstMsg.created_at,
                  prevTs,
                  key: itemKey(item),
                })
              }
            })
            return turns.map((turn) => {
              const sep = daySeparator(turn.prevTs, turn.firstTs) ?? timeGapSeparator(turn.prevTs, turn.firstTs)
              const avatar = turn.isUser ? userAvatar : agentAvatar
              const name = turn.isUser ? userName : (agent?.name ?? tr('助手'))
              const role = turn.isUser
                ? (me?.role === 'admin' ? tr('管理员') : me?.role === 'user' ? tr('用户') : null)
                : (agent?.role ?? null)
              return (
                <Fragment key={turn.key}>
                  {sep ? <div className="time-sep">{sep}</div> : null}
                  <div className={`msg-group${turn.isUser ? ' msg-group-self' : ' msg-group-peer'}`}>
                    <div className="msg-header">
                      <div className="msg-avatar">{avatar}</div>
                      <div className="msg-sender">
                        <span className="msg-sender-name">{name}</span>
                        {role ? <span className="msg-sender-role">{role}</span> : null}
                      </div>
                    </div>
                    <div className="msg-stack">
                      {turn.items.map((item) =>
                        item.type === 'explore'
                          ? <ExploreBlock
                              key={`explore-${item.items[0]!.id}`}
                              items={item.items}
                              stub={item.stub}
                              details={item.stubId ? state?.exploreDetails[item.stubId]?.rows : undefined}
                              detailError={item.stubId ? state?.exploreDetails[item.stubId]?.error : undefined}
                              onFetchDetail={agentId && activeId && item.stubId && item.stub
                                ? () => { void fetchExploreDetail(agentId, activeId, item.stubId!, item.stub!) }
                                : undefined}
                            />
                          : item.type === 'worker'
                            // ADR-135 D25: a delegation is a bubble — the worker's
                            // name, its state, its reply. Nothing else (no fold, no
                            // reply box, no deliverables row).
                            ? (() => {
                                const parsed = item.result
                                  ? parseInProcessSubagentResult(item.result.content ?? '')
                                  : null
                                const sid = parsed?.sessionId
                                return (
                                  <WorkerBubble
                                    key={itemKey(item)}
                                    name={item.name}
                                    reply={parsed?.reply}
                                    fact={sid ? sessionStatuses?.[sid] : undefined}
                                    hasResult={!!item.result}
                                    onOpen={sid
                                      ? () => openChild(item.name, sid, parsed?.reply ?? '')
                                      : undefined}
                                  />
                                )
                              })()
                            : <Bubble key={item.msg.id} msg={item.msg} literal={turn.isUser} />,
                      )}
                    </div>
                  </div>
                </Fragment>
              )
            })
          })() : null}
          {/* Failed draft: kept visible with an explicit retry (edge states). */}
          {state?.pendingSend ? (
            <div className="msg-group msg-group-self">
              <div className="msg-header">
                <div className="msg-avatar">{userAvatar}</div>
              </div>
              <div className="msg-stack">
                <div
                  className={`bubble bubble-self bubble-raw bubble-failed${state.pendingSend.state === 'sending' ? ' is-sending' : ''}`}
                >
                  {state.pendingSend.content}
                </div>
                {state.pendingSend.state === 'failed' ? (
                  <button
                    type="button"
                    className="btn btn-sm btn-danger"
                    onClick={() => agentId && activeId && void sendMessage(agentId, activeId)}
                  >
                    {tr('发送失败 · 重试')}
                  </button>
                ) : null}
              </div>
            </div>
          ) : null}
          {/* v1.1 §8: status line instead of streaming output. */}
          {state?.status && isActiveStatus(state.status) ? (
            <div className="status-line">
              <span className="status-pulse" aria-hidden />
              <span>{statusText(state.status)}</span>
            </div>
          ) : null}
          {/* Approval card: WS channel carries tool details (§8.1); the
              polling channel only knows a request is pending (§8.3). */}
          {!readOnly && approvalRequestId && agentId && activeId ? (
            <div className="list-section" role="group" aria-label={tr('工具审批')}>
              <ListRow
                label={<span className="row-title">{approval ? tr('允许执行 {{tool}}？', { tool: approval.toolName }) : tr('允许该工具执行？')}</span>}
                hint={approval ? approval.action || approval.riskLevel || tr('工具详情') : tr('工具详情请在桌面端查看')}
                value={
                  <span style={{ display: 'inline-flex', gap: 8 }}>
                    <button
                      type="button"
                      className="btn btn-sm btn-danger"
                      onClick={() => void decideApproval(agentId, activeId, approvalRequestId, false)}
                    >
                      {tr('拒绝')}
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm btn-success"
                      onClick={() => void decideApproval(agentId, activeId, approvalRequestId, true)}
                    >
                      {tr('允许')}
                    </button>
                  </span>
                }
              />
            </div>
          ) : null}
          {/* AskQuestion card — WS channel only (polling cannot see it, §8.3). */}
          {!readOnly && question && agentId && activeId ? (
            <div className="list-section" role="group" aria-label={tr('助手提问')}>
              <div className="question-card">
                <div className="question-text">{question.question}</div>
                {question.options.length > 0 ? (
                  <div className="question-options">
                    {question.options.map((opt) => (
                      <button
                        key={opt}
                        type="button"
                        className="question-option"
                        onClick={() => void answerQuestion(agentId, activeId, question.requestId, opt)}
                      >
                        {opt}
                      </button>
                    ))}
                  </div>
                ) : null}
                <div className="question-answer">
                  <input
                    className="input-field"
                    placeholder={tr('输入回答')}
                    aria-label={tr('回答输入框')}
                    value={answerDraft}
                    onChange={(e) => setAnswerDraft(e.target.value)}
                  />
                  <button
                    type="button"
                    className="btn btn-sm btn-accent"
                    disabled={!answerDraft.trim()}
                    onClick={() => {
                      void answerQuestion(agentId, activeId, question.requestId, answerDraft.trim())
                      setAnswerDraft('')
                    }}
                  >
                    {tr('回答')}
                  </button>
                </div>
              </div>
            </div>
          ) : null}
        </div>

        {/* Read-only sessions render NO composer at all. */}
        {readOnly ? null : (
          <Composer
            value={draft}
            placeholder={activeId ? tr('发送消息') : tr('发送第一条消息将自动新建会话')}
            onChange={setDraft}
            /* Settings cog sits on the LEFT, mirroring Desktop's
             * bottom-of-input toolbar (Model / Reasoning / Workspace
             * / Skill are leading cluster). Hidden before the user
             * has any session — the "send first message creates a
             * session" path has nothing to configure. */
            leading={
              activeId ? (
                <button
                  type="button"
                  className="composer-settings"
                  aria-label={tr('会话设置')}
                  onClick={() => setComposerMenu(true)}
                >
                  <Settings2 className="composer-send-icon" aria-hidden />
                </button>
              ) : null
            }
            button={button}
          />
        )}

        <Sheet open={switcherOpen} onClose={() => setSwitcherOpen(false)} title={agent?.name}>
          {/* High-frequency action. Sits at the TOP of the sheet so a tap
           * on the trailing action → tap on "新建会话" is the only path,
           * with no scroll required even when the session list is long.
           * The hairline below separates the "actions" group from the
           * "history" group (same iOS grouped-list idiom used elsewhere
           * in the app). Desktop keeps these two side-by-side at the
           * top level; mobile folds them into a sub-sheet but the
           * action is never more than one tap away from the entry. */}
          <ListRow
            label={tr('＋ 新建会话')}
            onClick={() => {
              setSwitcherOpen(false)
              void createSession(agentId!)
            }}
          />
          <div className="menu-sep" />
          {sessions.map((s) => {
            const isReadOnly = s.can_write === false
            return (
              <div key={s.session_id} className="sheet-row">
                <ListRow
                  onClick={() => {
                    setSwitcherOpen(false)
                    if (s.session_id !== activeId) void openSession(agentId!, s.session_id)
                  }}
                  label={
                    <span className="row-title">
                      {s.visibility === 'public' ? <span aria-label={tr('公开')}>🌐</span> : null}
                      {s.visibility === 'private' ? <span aria-label={tr('私有')}>🔒</span> : null}
                      {s.title}
                      {isReadOnly ? <span className="badge">{tr('只读')}</span> : null}
                    </span>
                  }
                  value={s.session_id === activeId ? '✓' : undefined}
                />
                {/* §5.4: delete and visibility live behind a per-row menu,
                    not on the row itself — a mis-tap on a chat list must
                    never destroy a conversation. */}
                <button
                  type="button"
                  className="sheet-row-more"
                  aria-label={tr('管理 {{title}}', { title: s.title })}
                  onClick={() => {
                    setSwitcherOpen(false)
                    setManageId(s.session_id)
                  }}
                >
                  ⋯
                </button>
              </div>
            )
          })}
          {sessionsHasMore ? (
            <ListRow label={tr('加载更多')} onClick={() => void loadMoreSessions(agentId!)} />
          ) : null}
          {/* ADR-135 §9 (D12): worker sub-sessions of the session on screen live
              in this same switcher — one list of "where the work is", not a
              second affordance on the navbar. Each opens read-only. */}
          {subagents.length > 0 ? (
            <>
              <div className="menu-sep" />
              <div className="menu-section-title">{tr('子会话')}</div>
              {subagents.map((c) => (
                <ListRow
                  key={c.sessionId}
                  label={<span className="row-title">{c.name}</span>}
                  hint={c.summary ? c.summary.slice(0, 60) : undefined}
                  value={sessionStatuses?.[c.sessionId]
                    ? workerStateWord(sessionStatuses[c.sessionId], true)
                    : undefined}
                  onClick={() => {
                    setSwitcherOpen(false)
                    openChild(c.name, c.sessionId, c.summary)
                  }}
                />
              ))}
            </>
          ) : null}
        </Sheet>

        {/* Per-session action sheet (§5.4). */}
        <Sheet open={!!manageId} onClose={() => setManageId(null)} title={tr('会话操作')}>
          {(() => {
            const target = sessions.find((s) => s.session_id === manageId)
            if (!target) return null
            const writable = target.can_write !== false
            const isPublic = target.visibility !== 'private'
            return (
              <>
                <ListRow
                  disabled={!writable}
                  hint={writable ? undefined : tr('只读会话无法修改')}
                  label={isPublic ? tr('🔒 设为私有') : tr('🌐 设为公开')}
                  onClick={() => {
                    setManageId(null)
                    void setSessionVisibility(agentId!, target.session_id, isPublic ? 'private' : 'public').then(() =>
                      useAgentStore.getState().refreshSessions(agentId!),
                    )
                  }}
                />
                <ListRow
                  destructive
                  disabled={!writable}
                  hint={writable ? undefined : tr('只读会话无法删除')}
                  label={tr('删除会话')}
                  onClick={() => {
                    setManageId(null)
                    void deleteSession(agentId!, target.session_id)
                  }}
                />
              </>
            )
          })()}
        </Sheet>

        {/* Composer settings (cog button → this sheet). Four sub-sheets
         *  mirror Desktop's bottom-of-input toolbar: Model / Reasoning /
         *  Workspace / Skill. The trail text on each row reflects the
         *  current value (`configSnap`) so the menu reads as a status
         *  surface, not a blank list. Tapping a row opens the matching
         *  sub-sheet — only one level open at a time. */}
        <Sheet open={composerMenu} onClose={() => setComposerMenu(false)} title={tr('会话设置')}>
          <div className="menu-section-title">{tr('输入选项')}</div>
          <button
            type="button"
            className="menu-row"
            onClick={() => { setModelOpen(true) }}
          >
            <span className="menu-row-icon"><Cpu className="h-4 w-4" /></span>
            <span className="menu-row-label">{tr('模型选择')}</span>
            <span className="menu-row-trail">{configSnap?.model ?? tr('默认')}</span>
            <span className="menu-row-arrow"><ChevronRight className="h-4 w-4" /></span>
          </button>
          <button
            type="button"
            className="menu-row"
            onClick={() => { setEffortOpen(true) }}
          >
            <span className="menu-row-icon"><Brain className="h-4 w-4" /></span>
            <span className="menu-row-label">{tr('推理深度')}</span>
            <span className="menu-row-trail">{effortLabel(configSnap?.reasoning_effort)}</span>
            <span className="menu-row-arrow"><ChevronRight className="h-4 w-4" /></span>
          </button>
          <button
            type="button"
            className="menu-row"
            onClick={() => { setWorkspaceOpen(true) }}
          >
            <span className="menu-row-icon"><Briefcase className="h-4 w-4" /></span>
            <span className="menu-row-label">{tr('工作区选择')}</span>
            <span className="menu-row-trail">{attachedWorkspaceLabel ?? tr('未附加')}</span>
            <span className="menu-row-arrow"><ChevronRight className="h-4 w-4" /></span>
          </button>
          <button
            type="button"
            className="menu-row"
            onClick={() => { setSkillOpen(true) }}
          >
            <span className="menu-row-icon"><Sparkles className="h-4 w-4" /></span>
            <span className="menu-row-label">{tr('技能选择')}</span>
            <span className="menu-row-trail">{activeSkill ? activeSkill.name : tr('无')}</span>
            <span className="menu-row-arrow"><ChevronRight className="h-4 w-4" /></span>
          </button>
          {activeSkill ? (
            <div className="menu-subsection menu-hint-row">
              <span className="menu-hint-row-text">
                {tr('下条消息将以技能「{{name}}」发送；发送后自动清除。', { name: activeSkill.name })}
              </span>
              <button
                type="button"
                className="btn btn-sm btn-solid"
                onClick={() => setActiveSkill(null)}
              >
                {tr('清除')}
              </button>
            </div>
          ) : null}
        </Sheet>

        {/* Model picker — real. Loads providers + configured models on
         *  open, intersecting each provider's `models[]` allowlist with
         *  `fetchProviderModels` so the user sees exactly what they
         *  picked in the vault, not the catalog. Tapping a row PATCHes
         *  the session config and refreshes the parent menu's trail. */}
        <ComposerModelSheet
          open={modelOpen}
          agentId={agentId ?? null}
          sessionId={activeId}
          current={configSnap}
          onClose={() => {
            setModelOpen(false)
            // Refresh the parent menu's badge after a write.
            if (agentId && activeId) void fetchSessionConfig(agentId, activeId).then(setConfigSnap).catch(() => undefined)
          }}
        />

        {/* Reasoning effort picker — real. Builds the offered-effort list
         *  from the current model's `default_reasoning_effort` and the
         *  universal set (`off | low | medium | high`), then PATCHes the
         *  chosen value to the session config. */}
        <ComposerEffortSheet
          open={effortOpen}
          agentId={agentId ?? null}
          sessionId={activeId}
          current={configSnap}
          onClose={() => {
            setEffortOpen(false)
            if (agentId && activeId) void fetchSessionConfig(agentId, activeId).then(setConfigSnap).catch(() => undefined)
          }}
        />

        {/* Workspace picker — wired. Reuses the same fetch + attach pair
         *  the AgentDrawer "工作区" tab uses; tapping a row attaches that
         *  workspace to the active session. */}
        <ComposerWorkspaceSheet
          open={workspaceOpen}
          agentId={agentId ?? null}
          sessionId={activeId}
          current={configSnap}
          onClose={() => setWorkspaceOpen(false)}
        />

        {/* Skill picker — real. Loads the agent's skills on open; tapping
         *  a row sets the local active-skill flag, which rides the next
         *  message as the wire `command` field (resolved by the agent's
         *  SkillRegistry — see lib/api.ts sendMessage). */}
        <ComposerSkillSheet
          open={skillOpen}
          agentId={agentId ?? null}
          current={activeSkill}
          onPick={(s) => {
            setActiveSkill(s)
            setSkillOpen(false)
          }}
          onClear={() => {
            setActiveSkill(null)
            setSkillOpen(false)
          }}
        />

        {agentId ? (
          <AgentDrawer open={drawerOpen} agentId={agentId} onClose={() => setDrawerOpen(false)} />
        ) : null}
      </div>
    </EdgeSwipe>
  )
}

/** The workspace sub-sheet inside the composer settings menu. Loads the
 *  agent's workspace list on open and lets the user attach one to the
 *  active session. Identical wiring to AgentDrawer's WorkspaceTab — both
 *  feed off `fetchWorkspaces` + `attachWorkspace` — but the surface is a
 *  plain Sheet so the user reads it as part of the composer flow, not as
 *  an agent-settings drawer. */
function ComposerWorkspaceSheet({
  open,
  agentId,
  sessionId,
  current,
  onClose,
}: {
  open: boolean
  agentId: string | null
  sessionId: string | null
  /** Picker mirrors the model/effort pattern: the row whose id matches
   *  `current.workspace_id` is rendered with the same `is-selected` tint
   *  and a trailing `Check`, so the user sees which workspace the
   *  session is actually attached to before they pick another. */
  current: SessionConfigSnapshot | null
  onClose: () => void
}) {
  const [items, setItems] = useState<WorkspaceEntry[] | null>(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [note, setNote] = useState<string | null>(null)

  // Re-fetch every time the sheet opens; the workspace list can grow on
  // another device (the desktop app) and we want this picker to show the
  // freshest set when the user opens it. `alive` mirrors ComposerModelSheet
  // / ComposerSkillSheet so a quick close-then-reopen doesn't fire
  // setState on a returned-null component.
  useEffect(() => {
    if (!open || !agentId) return
    let alive = true
    setLoading(true)
    setError(null)
    fetchWorkspaces(agentId)
      .then((list) => { if (alive) setItems(list) })
      .catch((e) => { if (alive) setError(e instanceof Error ? e.message : tr('加载失败')) })
      .finally(() => { if (alive) setLoading(false) })
    return () => { alive = false }
  }, [open, agentId])

  return (
    <Sheet open={open} onClose={onClose} title={tr('工作区选择')}>
      {note ? <div className="menu-subsection">{note}</div> : null}
      {loading ? <ListRow label={tr('载入中…')} /> : null}
      {error ? <ListRow label={error} destructive /> : null}
      {items && items.length === 0 ? (
        <ListRow label={tr('该 Bot 暂无工作区')} hint={tr('在桌面端添加')} />
      ) : null}
      {items?.map((ws) => {
        const id = ws.id
        if (!id) return null
        const label = ws.alias?.trim() || ws.path || id
        const access = ws.access === 'read-only' ? tr('只读') : tr('读写')
        const isCurrent = current?.workspace_id === id
        return (
          <ListRow
            key={id}
            label={label}
            value={
              <span className="cap-icons">
                <span>{access}</span>
                {isCurrent ? <Check size={14} className="cap-icon-check" /> : null}
              </span>
            }
            selected={isCurrent}
            onClick={() => {
              if (!agentId || !sessionId) {
                setNote(tr('当前会话未打开无法附加工作区'))
                return
              }
              attachWorkspace(agentId, sessionId, id)
                .then(() => {
                  // Close the sub so the user lands back on the parent
                  // menu (which re-fetches the snapshot on its onClose
                  // and updates the trail from "未附加" → "已附加" as the
                  // visible confirmation that the attach took). Keeping
                  // `note` for the error path only.
                  onClose()
                })
                .catch((e) => setNote(e instanceof Error ? e.message : tr('附加失败')))
            }}
          />
        )
      })}
    </Sheet>
  )
}

/** Human label for the reasoning-effort enum the backend understands.
 *  Centralised so the menu's "current" trail and the sub-sheet rows
 *  agree on the same string per value. */
const EFFORT_LABELS: Record<string, string> = {
  off: '关闭',
  low: '低',
  medium: '中',
  high: '高',
  minimal: '最小',
}
function effortLabel(v: string | null | undefined): string {
  if (!v) return tr('默认')
  return tr(EFFORT_LABELS[v] ?? v)
}

/** The four canonical effort values, ordered low → high. We always offer
 *  this set; the model picker can hide the picker entirely when the
 *  selected model has `reasoning: false` in its capability row, but the
 *  backend is the source of truth and will silently accept whatever we
 *  send — so it's safe to surface this list even before we've confirmed
 *  the model has reasoning. */
const EFFORT_OPTIONS = ['off', 'low', 'medium', 'high'] as const

/** Model sub-sheet. Intersects each vault key's `models[]` allowlist with
 *  the per-provider capability catalog so the list is exactly what the
 *  user would see in Desktop's ModelMenu. Tapping a row PATCHes the
 *  session config and closes the sheet; the parent re-pulls config on
 *  close so the "current" trail stays in sync. */
function ComposerModelSheet({
  open,
  agentId,
  sessionId,
  current,
  onClose,
}: {
  open: boolean
  agentId: string | null
  sessionId: string | null
  current: SessionConfigSnapshot | null
  onClose: () => void
}) {
  const [keys, setKeys] = useState<VaultKeyEntry[] | null>(null)
  const [catalog, setCatalog] = useState<Record<string, ProviderModel[]>>({})
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState<string | null>(null)

  // Re-load on every open. The vault can grow (the user adds a new key
  // in desktop); a stale list would silently miss the new provider.
  useEffect(() => {
    if (!open || !agentId) return
    let alive = true
    setLoading(true)
    setError(null)
    listKeys()
      .then(async (ks) => {
        if (!alive) return
        setKeys(ks)
        // Fire one capability fetch per unique provider; the per-account
        // catalog is identical so a 3-key provider doesn't trip 3 calls.
        const providers = [...new Set(ks.map((k) => k.provider))]
        const results = await Promise.all(providers.map((p) => fetchProviderModels(p)))
        if (!alive) return
        const map: Record<string, ProviderModel[]> = {}
        providers.forEach((p, i) => { map[p] = results[i]?.models ?? [] })
        setCatalog(map)
      })
      .catch((e) => setError(e instanceof Error ? e.message : tr('加载失败')))
      .finally(() => { if (alive) setLoading(false) })
    return () => { alive = false }
  }, [open, agentId])

  if (!open) return null

  // Build the displayed list: one row per (provider, account, model)
  // triple, intersected with the provider capability catalog so we don't
  // show an id the user hasn't enabled. Then group by provider so the
  // picker mirrors Desktop's flat ModelMenu (provider as section header,
  // models stacked under it) instead of repeating the provider on every
  // row.
  type Row = { provider: string; accountId: string | null; modelId: string; cap: ProviderModel | null }
  const rows: Row[] = []
  keys?.forEach((k) => {
    const ids = (k.models && k.models.length > 0) ? k.models : (k.default_model ? [k.default_model] : [])
    const caps = catalog[k.provider] ?? []
    for (const id of ids) {
      rows.push({ provider: k.provider, accountId: k.account_id ?? null, modelId: id, cap: caps.find((m) => m.id === id) ?? null })
    }
  })

  // Strip the leading "provider/" from a model id only when the tail is
  // actually longer (e.g. "openai/gpt-4o" → "gpt-4o"). Same rule as
  // Desktop's ModelMenu (ChatPanel.tsx ~L3610).
  const displayName = (id: string): string => {
    const slash = id.indexOf('/')
    if (slash < 0) return id
    const prefix = id.slice(0, slash)
    const tail = id.slice(slash + 1)
    return tail.length > prefix.length ? tail : id
  }

  // Group rows by provider. Sort each bucket by display name; sort
  // buckets by their first row's provider so the order is stable across
  // re-opens (matches Desktop's locale-compare).
  const groups = (() => {
    const m = new Map<string, Row[]>()
    for (const r of rows) {
      const bucket = m.get(r.provider)
      if (bucket) bucket.push(r)
      else m.set(r.provider, [r])
    }
    const cmp = (a: string, b: string) => a.toLowerCase().localeCompare(b.toLowerCase())
    return Array.from(m.entries())
      .map(([provider, rs]) => [
        provider,
        [...rs].sort((a, b) => cmp(displayName(a.modelId), displayName(b.modelId))),
      ] as const)
      .sort(([a], [b]) => cmp(a, b))
  })()

  return (
    <Sheet open={open} onClose={onClose} title={tr('模型选择')}>
      {loading ? <ListRow label={tr('载入中…')} /> : null}
      {error ? <ListRow label={error} destructive /> : null}
      {!loading && groups.length === 0 ? (
        <ListRow
          label={tr('尚未配置任何模型')}
          hint={tr('在桌面端的设置中配置 API 密钥和模型')}
          value={<span className="badge">{tr('桌面端')}</span>}
          disabled
        />
      ) : null}
      {groups.map(([provider, pRows], gIdx) => (
        <div key={provider}>
          {gIdx > 0 ? <div className="menu-sep" /> : null}
          <div className="menu-section-title">{provider}</div>
          {pRows.map((r) => {
            const isCurrent = current?.model === r.modelId && current?.provider === r.provider
            return (
              <ListRow
                key={`${r.provider}:${r.accountId ?? ''}:${r.modelId}`}
                label={displayName(r.modelId)}
                selected={isCurrent}
                value={
                  <span className="cap-icons">
                    {r.cap?.tool_call ? <Wrench size={12} className="cap-icon" /> : null}
                    {r.cap?.reasoning ? <Brain size={12} className="cap-icon-reasoning" /> : null}
                    {r.cap?.input_modalities?.includes('image') ? <ImageIcon size={12} className="cap-icon-image" /> : null}
                    {isCurrent ? <Check size={14} className="cap-icon-check" /> : null}
                  </span>
                }
                disabled={busy !== null}
                onClick={() => {
                  if (!agentId || !sessionId) return
                  setBusy(r.modelId)
                  patchSessionConfig(agentId, sessionId, {
                    model: r.modelId,
                    provider: r.provider,
                    account_id: r.accountId ?? undefined,
                  })
                    .then(() => onClose())
                    .catch((e) => setError(e instanceof Error ? e.message : tr('切换失败')))
                    .finally(() => setBusy(null))
                }}
              />
            )
          })}
        </div>
      ))}
    </Sheet>
  )
}

/** Reasoning-effort sub-sheet. Universal set, current selection badged.
 *  Writes one field; PATCH semantics leave everything else untouched. */
function ComposerEffortSheet({
  open,
  agentId,
  sessionId,
  current,
  onClose,
}: {
  open: boolean
  agentId: string | null
  sessionId: string | null
  current: SessionConfigSnapshot | null
  onClose: () => void
}) {
  const [busy, setBusy] = useState<string | null>(null)
  // Mirror ComposerModelSheet: surface a PATCH failure as a row, not
  // silent. Without this the user taps a row, the busy lock drops, and
  // nothing else happens — they think the tap didn't register.
  const [error, setError] = useState<string | null>(null)
  if (!open) return null
  return (
    <Sheet open={open} onClose={onClose} title={tr('推理深度')}>
      {error ? <ListRow label={error} destructive /> : null}
      {EFFORT_OPTIONS.map((v) => {
        const isCurrent = current?.reasoning_effort === v
        return (
          <ListRow
            key={v}
            label={effortLabel(v)}
            value={isCurrent ? <Check size={14} className="cap-icon-check" /> : undefined}
            selected={isCurrent}
            disabled={busy !== null}
            onClick={() => {
              if (!agentId || !sessionId) return
              setError(null)
              setBusy(v)
              patchSessionConfig(agentId, sessionId, { reasoning_effort: v })
                .then(() => onClose())
                .catch((e) => setError(e instanceof Error ? e.message : tr('切换失败')))
                .finally(() => setBusy(null))
            }}
          />
        )
      })}
    </Sheet>
  )
}

/** Skill sub-sheet. Renders the agent's skills as a list of rows; tap to
 *  pick one as the active skill for the next message. The "clear" row at
 *  the top drops the active skill without picking a new one. */
function ComposerSkillSheet({
  open,
  agentId,
  current,
  onPick,
  onClear,
}: {
  open: boolean
  agentId: string | null
  current: SkillEntry | null
  onPick: (s: SkillEntry) => void
  onClear: () => void
}) {
  const [skills, setSkills] = useState<SkillEntry[] | null>(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    if (!open || !agentId) return
    let alive = true
    setLoading(true)
    setError(null)
    fetchSkills(agentId)
      .then((r) => { if (alive) setSkills(r.skills ?? []) })
      .catch((e) => setError(e instanceof Error ? e.message : tr('加载失败')))
      .finally(() => { if (alive) setLoading(false) })
    return () => { alive = false }
  }, [open, agentId])

  if (!open) return null
  const enabled = skills?.filter((s) => s.enabled !== false) ?? []
  return (
    <Sheet open={open} onClose={onClear} title={tr('技能选择')}>
      {loading ? <ListRow label={tr('载入中…')} /> : null}
      {error ? <ListRow label={error} destructive /> : null}
      {current ? (
        <ListRow
          label={tr('清除当前选择「{{name}}」', { name: current.name })}
          onClick={onClear}
        />
      ) : null}
      {!loading && enabled.length === 0 ? (
        <ListRow
          label={tr('该 Bot 暂无技能')}
          hint={tr('在桌面端添加技能包')}
          value={<span className="badge">{tr('桌面端')}</span>}
          disabled
        />
      ) : null}
      {enabled.map((s) => (
        <ListRow
          key={s.name}
          label={s.name}
          hint={s.description ?? undefined}
          value={current?.name === s.name ? <span className="badge">{tr('当前')}</span> : undefined}
          onClick={() => onPick(s)}
        />
      ))}
    </Sheet>
  )
}
