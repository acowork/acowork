/**
 * Chat-session store — the mobile twin of Desktop's `chatSessionStore`
 * (design 27 §6.1/§6.5, plan Wave 5.5). The agent chat's PRIMARY surface is
 * a Chat session — a durable EVENT LOG; execution sessions live behind an
 * event row's "view run" drill, never as a live status mirror.
 *
 * Deliberate mobile deltas from the desktop version:
 * - NO transient streaming text. Mobile v1 renders complete messages only
 *   (design doc 25 §8: "no streaming, ever, in v1").
 * - NO chat-tab set. The pair has EXACTLY ONE Chat session (WeChat model,
 *   design 27 §5.4.4) — the screen opens the pair's default session and
 *   there is no second-session affordance on any client; execution sessions
 *   are reached through an event row's drill / history, same rule as
 *   desktop's pinned chat tab.
 * - Freshness reuses the ONE doorbell the app already subscribes:
 *   `acowork/users/{me}/chat/changed` fans out here through
 *   `wakeAgentChat()` next to `wakeUserChat()` (main.tsx). Content-free
 *   signal → HTTP re-read, never a patched row.
 */

import { create } from 'zustand'
import {
  GatewayError,
  addressGroupMessage as addressGroupMessageApi,
  fanoutMentions,
  fetchChatMessages,
  fetchDefaultChatSession,
  sendChatMessage,
  stopSession,
} from '../lib/api'
import { TURN_INFLIGHT_DEADLINE_MS, type InflightTurn } from '../lib/chatTurnInflight'
import { toWireAttachedItems, type WorkspaceRef } from '../lib/attachedItems'
import {
  dropCachedPairSession,
  dropCachedWindow,
  getCachedPairSession,
  getCachedWindow,
  putCachedPairSession,
  putCachedWindow,
} from '../lib/sessionWindowCache'
import { useAuthStore } from './authStore'
import { noteChatRows } from './chatBlockStore'
import { visibleChat } from '../lib/visibleChat'
import type { ChatMessageRow, ChatSessionInfo } from '../lib/types'

/**
 * Rows per transcript page.
 *
 * 20, not 50: the window is what `GET /api/chat-blocks/{id}?refs=` then has to
 * resolve, and a cold block cache makes that a Gateway→Runtime round trip per
 * execution session — 50 rows of a long conversation drag in an order of
 * magnitude more blocks than the phone can show on entry. The rest arrives on
 * scroll (`loadOlder`), which is the point of a paged window.
 */
const PAGE = 20

interface AgentChatState {
  /** The pair's default Chat session id; null until resolved or failed. */
  sessionId: string | null
  /** True once `openAgent` resolved (or failed) — the screen's loading gate. */
  resolved: boolean
}

interface Window {
  /** Older pages, ascending, prepended by `loadOlder`. */
  older: ChatMessageRow[]
  /** Newest window, replaced wholesale on refresh. */
  tail: ChatMessageRow[]
  tailLoaded: number
  total: number
  loadingOlder: boolean
  /**
   * True once a page has actually landed for this session.
   *
   * Without it "no rows" is two different facts — "the transcript is empty"
   * and "the first page is still in flight" — and the screen rendered the
   * first as the empty state, flashing "还没有消息，发一条开始对话" over a
   * conversation that has hundreds of messages.
   */
  loaded: boolean
  /**
   * True while these rows are the device's CACHED copy, painted before the
   * revalidating read landed — `lib/sessionWindowCache`.
   *
   * It is what tells "the service no longer has this session" (404) from "the
   * rows are merely stale": a 404 over cached rows means the pair this device
   * remembered is dead, and the surface resolves it again instead of showing a
   * conversation that does not exist. The revalidating read clears the flag.
   */
  fromCache: boolean
}

/** How a revalidating read ended. `gone` — the service says this session does
 *  not exist for this caller (404/403); `error` — anything else, including
 *  being offline. */
export type RefreshOutcome = 'ok' | 'gone' | 'error'

interface ChatSessionStore {
  byAgent: Record<string, AgentChatState>
  windows: Record<string, Window>
  /** The POST this device has in flight. Deliberately NOT the wait-line / lock
   *  signal on its own: a POST answers as soon as delivery lands (~150 ms),
   *  while the turn's first durable row can be a minute behind it — that window
   *  is `inflight`'s job. */
  sending: Record<string, boolean>
  /** The turn this device sent and has not seen an outcome for, per Chat
   *  session — ADR-106 D9's first-person claim. Written from the send's own
   *  response (the id the Gateway gave the human's row), dropped when the
   *  surface sees a row answer it (`settleTurn`) or when the deadline passes
   *  (`expireTurn`). In-memory only: a reload — or returning to this screen —
   *  has no send of its own to claim, and so shows no wait line. */
  inflight: Record<string, InflightTurn | undefined>
  /** Stop claiming a turn because the transcript already answers it. */
  settleTurn(chatSessionId: string, messageId: string): void
  /** Stop claiming a turn because its outcome rows never arrived. */
  expireTurn(chatSessionId: string, messageId: string): void

  /** Pending "Add to Chat" references, per Chat session (Desktop's
   *  `attachedContext`). They are composer state, not transcript state: a
   *  document is never copied into the Chat store, the reference rides the
   *  next send and is dropped once it has gone out. */
  attachedRefs: Record<string, WorkspaceRef[]>
  /** Idempotent by `ref.id` — adding the same document twice is one chip. */
  addAttachedRef(chatSessionId: string, ref: WorkspaceRef): void
  removeAttachedRef(chatSessionId: string, id: string): void

  openAgent(agentId: string): Promise<void>
  /** Open a group's transcript. The window is keyed by the session id, so
   *  the paging / refresh machinery is shared with the 1:1 surface verbatim. */
  openGroup(chatSessionId: string): Promise<void>
  /** Send into a group: every send takes the intent channel, which writes the
   *  ONE row and routes per target (design 27 §5.3.1). `targets` carries the
   *  @-ed agents; an EMPTY list archives the row (no bot addressed). Talking
   *  to a bot later is `addressGroupMessage`. `inReplyTo` (a block's in-place
   *  reply, or a round's reference row) takes the level-1 `chat-message`
   *  branch instead, which the backend also accepts for group sessions
   *  (design 27 §5.5.4). */
  sendGroupText(
    chatSessionId: string,
    text: string,
    targets: string[],
    inReplyTo?: string,
    attachmentIds?: string[],
    address?: ChatAddress,
    /** See Desktop's `sendGroupText` — the ids this send is expected to reach,
     *  read off the ladder's inputs at send time (ADR-106 revision 2026-11-08). */
    responders?: string[],
    /** One-step send: take effect now and abort the run this lands on. */
    interrupt?: boolean,
  ): Promise<boolean>
  /** In-place re-address: union `@` targets onto an existing own unanswered
   *  `user_message` (TO chip) and deliver without a second bubble. */
  addressGroupMessage(
    chatSessionId: string,
    messageId: string,
    targets: string[],
  ): Promise<boolean>
  refresh(chatSessionId: string): Promise<RefreshOutcome>
  loadOlder(chatSessionId: string): Promise<void>
  sendText(
    chatSessionId: string,
    text: string,
    inReplyTo?: string,
    attachmentIds?: string[],
    address?: ChatAddress,
    /** Agent instances this send is expected to reach (ADR-106 revision
     *  2026-11-08) — recorded on the claim so the surface can render the
     *  turn header. For a 1:1 chat this is its peer. */
    responders?: string[],
    /** One-step send: take effect now and abort the run this lands on. */
    interrupt?: boolean,
  ): Promise<boolean>
  /** The composer's Stop circle: interrupt the running turn and hand back this
   *  device's send claim. `claimKey` is the Chat session that owns the claim
   *  (absent on the execution surface, which keeps its own pending state). */
  stopTurn(agentId: string, execSessionId: string, claimKey?: string): Promise<void>
  /** The doorbell reaction: re-read the one session that can be on screen. */
  wake(): Promise<void>
}

const emptyWindow = (): Window => ({
  older: [],
  tail: [],
  tailLoaded: 0,
  total: 0,
  loadingOlder: false,
  loaded: false,
  fromCache: false,
})

/** The account the transcript cache is scoped to; `''` when nobody is signed
 *  in — no cached transcript is read or written then. */
const cacheOwner = (): string => useAuthStore.getState().me?.user_id ?? ''

/** The service refusing the session itself, as opposed to not answering. */
const isGone = (e: unknown): boolean =>
  e instanceof GatewayError && (e.status === 404 || e.status === 403)

/**
 * Paint this device's cached page for `chatSessionId` so the surface has rows
 * before the revalidating read is answered.
 *
 * A window already loaded in this process outranks the cache: it is at least
 * as new as anything on disk, and repainting would flash older rows every time
 * the surface is re-entered.
 */
function paintCachedWindow(owner: string, chatSessionId: string): void {
  if (!owner) return
  const cached = getCachedWindow(owner, chatSessionId)
  if (!cached || cached.messages.length === 0) return
  useChatSessionStore.setState((s) => {
    const live = s.windows[chatSessionId]
    if (live?.loaded && !live.fromCache) return s
    return {
      windows: {
        ...s.windows,
        [chatSessionId]: {
          ...emptyWindow(),
          tail: cached.messages,
          tailLoaded: cached.messages.length,
          total: cached.total,
          loaded: true,
          fromCache: true,
        },
      },
    }
  })
}

/** ADR-106 D6's explicit address — the fact the human supplied, which no
 *  client and no model may re-decide. ADR-135 D27 retired the `@` picker that
 *  used to fill it, so what still produces an address is the card answer (D6
 *  levels 3/5) and the execution block's own inline input (`targetSession`).
 *  It is sent only when the surface actually carries one — an absent address is
 *  what puts a turn on the ladder's lower levels. */
export interface ChatAddress {
  /** 1:1 form: the session the human named for this agent. */
  targetSession?: string
  /** Group form (design 27 §5.3.1): agent instance id -> the session named for
   *  THAT agent. Keys must be inside the send's targets. Produced by the
   *  addressing-card answer, where the human genuinely chooses a delivery. */
  targetSessions?: Record<string, string>
  /** D6's cheap escape beside every suggestion: continue nothing, new work. */
  forceNew?: boolean
  /** Group form of the same refusal, per agent instance id: one utterance
   *  fans out to several agents, and refusing continuation for one must not
   *  quietly start a new session for the others. */
  forceNewFor?: string[]
  /** The id of the row being RE-delivered. Answering a `session_choice` /
   *  `confirm_continue` card re-sends the human's own utterance, now addressed,
   *  and the backend dedupes on this id — so the transcript keeps one message
   *  instead of drawing the same sentence twice. */
  messageId?: string
}

export const useChatSessionStore = create<ChatSessionStore>((set, get) => ({
  byAgent: {},
  windows: {},
  sending: {},
  inflight: {},

  attachedRefs: {},

  addAttachedRef: (chatSessionId, ref) =>
    set((s) => {
      const list = s.attachedRefs[chatSessionId] ?? []
      // Same reference twice, or a session with nothing pending, must not hand
      // subscribers a new object identity.
      if (list.some((c) => c.id === ref.id)) return s
      return { attachedRefs: { ...s.attachedRefs, [chatSessionId]: [...list, ref] } }
    }),

  removeAttachedRef: (chatSessionId, id) =>
    set((s) => {
      const list = s.attachedRefs[chatSessionId]
      if (!list) return s
      return { attachedRefs: { ...s.attachedRefs, [chatSessionId]: list.filter((c) => c.id !== id) } }
    }),

  settleTurn: (chatSessionId, messageId) => dropTurn(chatSessionId, messageId),

  expireTurn: (chatSessionId, messageId) => dropTurn(chatSessionId, messageId),

  openAgent: async (agentId) => {
    const existing = get().byAgent[agentId]
    if (existing?.resolved) return
    const owner = cacheOwner()

    // First frame: the transcript this device last rendered for the bot,
    // painted before any round trip. The pair's session id is part of the
    // cached answer — a window nothing can address would paint nothing.
    const cachedSession = getCachedPairSession(owner, agentId)
    if (cachedSession) {
      paintCachedWindow(owner, cachedSession)
      set((s) => ({
        byAgent: { ...s.byAgent, [agentId]: { sessionId: cachedSession, resolved: true } },
      }))
      const outcome = await get().refresh(cachedSession)
      // Landed, or failed transiently (offline): either way the cached rows
      // stay up, and the next wake() catches them up. Only `gone` means the
      // pair this device remembered no longer exists.
      if (outcome !== 'gone') return
      dropCachedPairSession(owner, agentId)
    }

    try {
      const session: ChatSessionInfo = await fetchDefaultChatSession(agentId)
      putCachedPairSession(owner, agentId, session.session_id)
      set((s) => ({
        byAgent: { ...s.byAgent, [agentId]: { sessionId: session.session_id, resolved: true } },
      }))
      await get().refresh(session.session_id)
    } catch (e) {
      // Failed → the screen shows its own error; never spin forever.
      console.warn(`openAgent(${agentId}) failed:`, e)
      set((s) => ({
        byAgent: { ...s.byAgent, [agentId]: { sessionId: null, resolved: true } },
      }))
    }
  },

  openGroup: async (chatSessionId) => {
    // The group's session id arrives with the route, so the cached page can be
    // painted before the read that revalidates it — no resolve step in between.
    paintCachedWindow(cacheOwner(), chatSessionId)
    await get().refresh(chatSessionId)
  },

  sendGroupText: async (
    chatSessionId,
    text,
    targets,
    inReplyTo,
    attachmentIds,
    address,
    responders,
    interrupt,
  ) => {
    const me = useAuthStore.getState().me?.user_id
    if (!me || get().sending[chatSessionId]) return false
    set((s) => ({ sending: { ...s.sending, [chatSessionId]: true } }))
    let ok = false
    // The composer's pending references ride this one send (both branches):
    // they are attached to the utterance, not to a delivery path. Read once,
    // so the send and the tray-clear afterwards speak about the same list.
    const attachedItems = toWireAttachedItems(get().attachedRefs[chatSessionId] ?? [])
    try {
      // Which row this send owes a claim on, once the response says somebody
      // took it. `null` for a send nothing was delivered to.
      let claimed: string | null = null
      // Prefer the wire's delivered targets when present (panel truncates to
      // the host); fall back to the caller's ladder answer for replies.
      let claimedResponders: string[] | undefined
      if (inReplyTo) {
        // Reply to a round's block: the 1:1 channel resolves the reference row
        // into its agent and execution session (ADR-106 D6 level 1); group
        // sessions are accepted for exactly this case (design 27 §5.5.4). A
        // level-2 address cannot ride this branch — level 1 already named the
        // session, and the backend drops `force_new` wherever an address exists.
        const resp = await sendChatMessage(
          me,
          chatSessionId,
          text,
          inReplyTo,
          attachmentIds,
          address,
          attachedItems,
          interrupt,
        )
        if (resp.status === 'delivered') claimed = resp.message_id
      } else {
        // Every other group send takes the one entry: `targets` carries the
        // @-ed agents; an empty list archives the row. Talking to a bot later
        // is `addressGroupMessage`. Splitting the two cases client-side is
        // what used to make an un-addressed reply vanish.
        const resp = await fanoutMentions(
          me,
          chatSessionId,
          text,
          targets,
          attachmentIds,
          address,
          attachedItems,
          interrupt,
        )
        // One row, N deliveries: the claim is on the ROW's id, and any target
        // that took the turn owes that row an answer. `archived` (no target)
        // and an all-failed fan-out owe none — a failed target already wrote
        // its own receipt server-side, and an archived row is the whole outcome.
        //
        // Responders come from the wire's delivered targets, not the client's
        // @ list: with panel_enabled the Gateway truncates to the host
        // (ADR-138), so arming every mentioned bot would paint a false wait
        // line.
        const delivered = (resp.results ?? [])
          .filter((r) => r.status === 'delivered' && !!r.target?.trim())
          .map((r) => r.target!.trim())
        if (delivered.length > 0) {
          claimed = resp.message_id
          claimedResponders = delivered
        }
      }
      ok = true
      if (claimed) armTurn(chatSessionId, claimed, claimedResponders ?? responders)
    } catch (e) {
      console.warn('[chatSessionStore] group send failed:', e)
    } finally {
      set((s) => ({ sending: { ...s.sending, [chatSessionId]: false } }))
    }
    if (ok) {
      // The reference belongs to the utterance that just went out — a failed
      // send keeps the chips, because nothing was attached to anything.
      if (attachedItems) {
        set((s) => ({ attachedRefs: { ...s.attachedRefs, [chatSessionId]: [] } }))
      }
    }
    if (ok) await get().refresh(chatSessionId)
    return ok
  },

  addressGroupMessage: async (chatSessionId, messageId, targets) => {
    const me = useAuthStore.getState().me?.user_id
    if (!me || targets.length === 0 || get().sending[chatSessionId]) return false
    set((s) => ({ sending: { ...s.sending, [chatSessionId]: true } }))
    let ok = false
    try {
      const resp = await addressGroupMessageApi(me, chatSessionId, messageId, targets)
      const mentions = Array.isArray(resp.mentions) ? resp.mentions : targets
      // Optimistic chip: rewrite the row's mentions in the loaded window so the
      // TO capsule appears before the forced refresh lands.
      set((s) => {
        const w = s.windows[chatSessionId]
        if (!w) return s
        const patch = (rows: ChatMessageRow[]) =>
          rows.map((r) =>
            r.meta?.message_id === messageId
              ? { ...r, meta: { ...r.meta, mentions: [...mentions] } }
              : r,
          )
        return {
          windows: {
            ...s.windows,
            [chatSessionId]: { ...w, older: patch(w.older), tail: patch(w.tail) },
          },
        }
      })
      if ((resp.results ?? []).some((r) => r.status === 'delivered')) {
        armTurn(chatSessionId, resp.message_id || messageId, targets)
      }
      ok = true
    } catch (e) {
      console.warn('[chatSessionStore] address failed:', e)
    }
    set((s) => ({ sending: { ...s.sending, [chatSessionId]: false } }))
    if (ok) await get().refresh(chatSessionId)
    return ok
  },

  refresh: async (chatSessionId) => {
    const owner = cacheOwner()
    try {
      const page = await fetchChatMessages(chatSessionId, 0, PAGE)
      // The newest window, ascending; older pages already held stay put.
      set((s) => ({
        windows: {
          ...s.windows,
          [chatSessionId]: {
            ...(s.windows[chatSessionId] ?? emptyWindow()),
            tail: page.messages,
            tailLoaded: page.messages.length,
            total: page.total,
            loaded: true,
            fromCache: false,
          },
        },
      }))
      putCachedWindow(owner, chatSessionId, { messages: page.messages, total: page.total })
      // ADR-135 §9: the chat log gained rows — the signal a run bubble's block
      // re-reads on (no round doorbell, no interval).
      noteChatRows(chatSessionId)
      return 'ok'
    } catch (e) {
      // Rows this device cached, and the service says the session is gone:
      // the cached copy is dead, not stale. Drop it (and its window) so the
      // surface resolves the pair again instead of rendering a conversation
      // that no longer exists.
      if (isGone(e) && get().windows[chatSessionId]?.fromCache) {
        set((s) => {
          const windows = { ...s.windows }
          delete windows[chatSessionId]
          return { windows }
        })
        dropCachedWindow(owner, chatSessionId)
        return 'gone'
      }
      // hidden 404 / transient — keep the rendered window
      return 'error'
    }
  },

  loadOlder: async (chatSessionId) => {
    const w = get().windows[chatSessionId]
    if (!w || w.loadingOlder || w.tailLoaded >= w.total) return
    set((s) => ({
      windows: { ...s.windows, [chatSessionId]: { ...w, loadingOlder: true } },
    }))
    try {
      const page = await fetchChatMessages(chatSessionId, w.tailLoaded, PAGE)
      set((s) => {
        const cur = s.windows[chatSessionId]
        if (!cur) return s
        return {
          windows: {
            ...s.windows,
            [chatSessionId]: {
              ...cur,
              older: [...page.messages, ...cur.older],
              tailLoaded: cur.tailLoaded + page.messages.length,
              loadingOlder: false,
            },
          },
        }
      })
    } catch {
      set((s) => {
        const cur = s.windows[chatSessionId]
        return cur ? { windows: { ...s.windows, [chatSessionId]: { ...cur, loadingOlder: false } } } : s
      })
    }
  },

  sendText: async (
    chatSessionId,
    text,
    inReplyTo,
    attachmentIds,
    address,
    responders,
    interrupt,
  ) => {
    const me = useAuthStore.getState().me?.user_id
    if (!me || get().sending[chatSessionId]) return false
    set((s) => ({ sending: { ...s.sending, [chatSessionId]: true } }))
    let ok = false
    const attachedItems = toWireAttachedItems(get().attachedRefs[chatSessionId] ?? [])
    try {
      const resp = await sendChatMessage(
        me,
        chatSessionId,
        text,
        inReplyTo,
        attachmentIds,
        address,
        attachedItems,
        interrupt,
      )
      ok = true
      // The claim starts here, from the id the Gateway gave THIS row. A failed
      // delivery is not claimed: that arm writes no receipt into the Chat, so a
      // claim would wait for a row that cannot exist and lock the composer for
      // the whole deadline.
      if (resp.status === 'delivered') armTurn(chatSessionId, resp.message_id, responders)
    } catch (e) {
      console.warn('chat send failed:', e)
    } finally {
      set((s) => ({ sending: { ...s.sending, [chatSessionId]: false } }))
    }
    // The durable row exists before the delivery returns (§5.1), so one
    // re-read right after the response is enough — the doorbell covers
    // everything the sender's own device did not render.
    if (ok) {
      if (attachedItems) {
        set((s) => ({ attachedRefs: { ...s.attachedRefs, [chatSessionId]: [] } }))
      }
      await get().refresh(chatSessionId)
    }
    return ok
  },

  stopTurn: async (agentId, execSessionId, claimKey) => {
    // Optimistic, exactly like Desktop's `sendStop`: the claim goes first so
    // the surface stops saying "正在处理…" the moment the human says stop, and
    // the Runtime's own Stop row settles the transcript a beat later.
    const cur = claimKey ? get().inflight[claimKey] : undefined
    if (claimKey && cur) dropTurn(claimKey, cur.messageId)
    try {
      await stopSession(agentId, execSessionId)
    } catch (e) {
      console.warn('[chatSessionStore] stop failed:', e)
    }
  },

  wake: async () => {
    // The doorbell names nothing (no subscription ACL on the broker), so the
    // listener decides. On mobile at most ONE transcript is visible, and
    // re-reading one is a window page plus a block resolution per execution
    // session: re-read that one, and drop the signal when nothing is showing.
    // Refreshing every chat this process ever opened made the doorbell cost
    // grow with uptime and with how many bots had been tapped.
    const visible = visibleChat()
    if (!visible) return
    if (visible.kind === 'agent') {
      const sessionId = get().byAgent[visible.agentId]?.sessionId
      if (sessionId) await get().refresh(sessionId)
      return
    }
    await get().refresh(visible.chatSessionId)
  },
}))

/** Presence fan-out target: the chat/changed doorbell also wakes agent chats. */
export function wakeAgentChat(): void {
  void useChatSessionStore.getState().wake()
}

// ── The in-flight turn claim (ADR-106 D9) ──────────────────────────────
//
// Kept in the store rather than in the screen's state because it is a fact
// about the SEND, not about what is mounted: navigating to another screen and
// back must not resurrect a wait line the transcript never answered, and the
// deadline must still run while no Chat surface is on screen. The screen only
// READS the claim and hands it back once a row answers it (`settleTurn`).
//
// A release is matched against the messageId it may clear so a stale deadline
// cannot drop a fresher turn's claim. `TURN_INFLIGHT_DEADLINE_MS` is the
// backstop for the case the surface cannot see: a Runtime that died between
// delivery and round open writes no outcome row, and without a deadline the
// composer would stay locked for good.

const turnTimers = new Map<string, ReturnType<typeof setTimeout>>()

/** Claim the turn this device just sent, and arm its deadline. */
function armTurn(chatSessionId: string, messageId: string, responders?: string[]): void {
  if (!messageId) return
  useChatSessionStore.setState((s) => ({
    inflight: {
      ...s.inflight,
      [chatSessionId]: {
        messageId,
        at: Date.now(),
        ...(responders && responders.length > 0 ? { responders } : {}),
      },
    },
  }))
  const prev = turnTimers.get(chatSessionId)
  if (prev !== undefined) clearTimeout(prev)
  turnTimers.set(
    chatSessionId,
    setTimeout(() => {
      turnTimers.delete(chatSessionId)
      dropTurn(chatSessionId, messageId)
    }, TURN_INFLIGHT_DEADLINE_MS),
  )
}

/** Release the claim — only if `messageId` is still the one being claimed. */
function dropTurn(chatSessionId: string, messageId: string): void {
  const cur = useChatSessionStore.getState().inflight[chatSessionId]
  if (!cur || cur.messageId !== messageId) return
  const timer = turnTimers.get(chatSessionId)
  if (timer !== undefined) {
    clearTimeout(timer)
    turnTimers.delete(chatSessionId)
  }
  useChatSessionStore.setState((s) => ({
    inflight: { ...s.inflight, [chatSessionId]: undefined },
  }))
}
