import { newId } from './lib/id'
import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { App } from './App'
import { setChatTransport } from './stores/chatStore'
import { setDirectorySource, useAgentStore } from './stores/agentStore'
import { httpChatTransport, fetchAgents, fetchNodes, fetchDirectory, mapBotInbox, tokenClaims, userChatChangedTopic, fetchMe } from './lib/api'
import { initLanguage, applyAccountLanguage } from './i18n'
import { setRealtimeDeps } from './lib/realtime'
import { setPresenceDeps, startPresence, stopPresence } from './lib/presence'
import { blockRefOf } from './lib/chatBlocks'
import { noteRoundState } from './stores/chatBlockStore'
import { setChatPushChannel, wakeUserChat } from './stores/userChatStore'
import { wakeAgentChat } from './stores/chatSessionStore'
import { wakeGroupChat } from './stores/projectGroupStore'
import { startSafeAreaSync } from './lib/safeArea'
import type { ConnectOpts } from './lib/mqtt-wire'
import { useAuthStore } from './stores/authStore'
import { useSettingsStore } from './stores/settingsStore'
import type { AgentSummary, NodeRow, UserSummary } from './lib/types'
import './styles/tokens.css'
import './styles/app.css'
import './styles/mobile.css'

// Wire the transport before the first render: a screen that mounts and
// immediately calls openSession would otherwise find a null transport and
// silently no-op. `httpChatTransport` is the complete implementation —
// spreading overrides over it silently dropped its 404 handling, so bind
// the object itself and nothing else.
setChatTransport(httpChatTransport)

/* Realtime channel selection (v1.2 §8.0): both shapes now expose the
 * MQTT-over-WS bridge at `/mqtt` — the relay one rides the public https entry
 * (`wss://<gw-id>.relay/mqtt`), the LAN one is the Gateway's main listener.
 * A Gateway without the account system fails the CONNECT closed, and both
 * engines then fall back to polling on their own. */
function mqttWsUrl(): string | null {
  const u = useAuthStore.getState().baseUrl
  if (u.startsWith('https://')) return `wss://${u.slice('https://'.length)}/mqtt`
  if (u.startsWith('http://')) return `ws://${u.slice('http://'.length)}/mqtt`
  return null
}

/** MQTT 3.1.1 cannot re-authenticate, so every (re)connect must carry a live
 *  token — ask for a rotation before it expires (Desktop refresher semantics,
 *  §8.1). `clientId` is a callback because the two channels must not share
 *  one: a duplicate CONNECT takes the other socket's session over. */
async function mqttConnectOpts(clientId: (sub: string, device: string) => string): Promise<ConnectOpts | null> {
  const auth = useAuthStore.getState()
  if (!auth.accessToken) return null
  const claims = tokenClaims(auth.accessToken)
  const nearExpiry = claims.exp !== undefined && claims.exp * 1000 - Date.now() < 60_000
  const token = nearExpiry ? await auth._refresh() : auth.accessToken
  if (!token) return null
  const sub = tokenClaims(token).sub ?? 'mobile'
  return { clientId: clientId(sub, deviceId()), username: sub, password: token }
}

const sessionClientId = (sub: string, device: string): string => `user:${sub}:mobile:${device}`

setRealtimeDeps({
  wsUrl: mqttWsUrl,
  connectOpts: () => mqttConnectOpts(sessionClientId),
})

/* Presence rides its own connection (§8.1): the session channel dies with the
 * chat screen while the list needs verdicts all the time. The `-presence`
 * suffix stays inside the device segment — the Gateway's
 * `remote_client_shape` rejects a fourth colon in a client id.
 *
 * The same socket also carries my account's chat doorbell (design doc 25 §8), so
 * a message from another device lands in milliseconds instead of on the next
 * poll — and when the subscribe is refused, `onChatChannel(false)` re-arms the
 * store's fallback timer rather than leaving the thread silently stale. */
setPresenceDeps({
  wsUrl: mqttWsUrl,
  connectOpts: () => mqttConnectOpts((sub, device) => `${sessionClientId(sub, device)}-presence`),
  onUpdate: (agentId, update) => useAgentStore.getState().applyPresence(agentId, update.status),
  onSessionState: (agentId, sessionId, status) =>
    useAgentStore.getState().applySessionState(agentId, sessionId, status),
  // Retained `.../inbox` snapshot: one row's title and timestamp, patched in
  // place. Mapped here so the store never sees a wire field name.
  onBotInbox: (agentId, snap) => useAgentStore.getState().applyBotInbox(agentId, mapBotInbox(snap)),
  // ADR-106 revision (2026-11-03): a round reached a terminal outcome or parked
  // on a card. The signal is the notification face ADR-106's `exec → chat`
  // zero-write left out — it names the round and the Chat, never the content, so
  // the block store re-reads its projection and nothing else moves.
  onRoundState: (agentId, sessionId, sig) => {
    const ref = blockRefOf({
      agent_instance_id: agentId,
      agent_session_id: sessionId,
      round_id: sig.roundId,
    })
    if (ref) noteRoundState(sig.chatSessionId, ref)
  },
  chatTopic: () => {
    const me = useAuthStore.getState().me?.user_id
    return me ? userChatChangedTopic(me) : null
  },
  onChatWake: () => {
    void wakeUserChat()
    // Same doorbell, second consumer: an agent-chat row write lands here too
    // (design 27 §6.5 — the signal is content-free, every watcher re-reads).
    wakeAgentChat()
    // Third consumer: the group inbox's previews and unread counts, and the
    // open group's window, ride the same signal (design 27 §4.4).
    void wakeGroupChat()
  },
  onChatChannel: setChatPushChannel,
})

function deviceId(): string {
  const KEY = 'acowor...'
  try {
    let id = localStorage.getItem(KEY)
    if (!id) {
      id = newId()
      localStorage.setItem(KEY, id)
    }
    return id
  } catch {
    return newId()
  }
}

// Directory source: wire shapes → store shapes. The mapping lives at the
// transport boundary so no store ever sees a Gateway field name.
setDirectorySource({
  loadAgents: async (): Promise<AgentSummary[]> => {
    const rows = await fetchAgents()
    return rows.map((r) => ({
      id: r.instance_id,
      name: r.display_name ?? r.name,
      node_id: r.node_id,
      role: r.role ?? null,
      icon: r.builtin_avatar ?? null,
      avatar: r.avatar ?? null,
      status: !r.alive ? 'offline' : r.lifecycle === 'failed' ? 'error' : 'idle',
      recent: r.recent ? mapBotInbox(r.recent) : null,
    }))
  },
  loadUsers: async (): Promise<UserSummary[]> => {
    const rows = await fetchDirectory()
    return rows.map((u) => ({
      id: u.user_id,
      display_name: u.display_name,
      role: u.role,
      avatar: u.avatar ?? null,
      builtin_avatar: u.builtin_avatar ?? null,
    }))
  },
  loadNodes: async (): Promise<NodeRow[]> => {
    const rows = await fetchNodes()
    // Server already filtered by can_view; keep the wire shape (identity +
    // liveness is all the inbox needs). Pass through node_id/online/node_name.
    return rows.map((n) => ({ node_id: n.node_id, online: n.online, node_name: n.node_name ?? null }))
  },
})

// Appearance is applied before the shell renders: a light flash on a
// dark-theme phone reads as a broken app, and the CSS cannot resolve
// 跟随系统 + an explicit override by itself (see lib/theme.ts).
const stopThemeWatch = useSettingsStore.getState().start()
// Same reason, same lifecycle: the status-bar clearance has to be on `:root`
// before the first navbar paints, or the back button lands under the clock
// on notch-less Android (see lib/safeArea.ts).
const stopSafeAreaWatch = startSafeAreaSync()
if (import.meta.hot) {
  import.meta.hot.dispose(() => stopThemeWatch())
  import.meta.hot.dispose(() => stopSafeAreaWatch())
}

// Resolve the UI language before the first render so boot screens never
// flash zh-CN and then switch when /api/auth/me lands.
initLanguage()
// Cold start: decide the boot phase from persisted state (§7.1).
void useAuthStore.getState().boot()
// Sleep/wake and Wi-Fi hops are the usual reason a saved Gateway URL goes
// stale. `boot()` runs once on cold start only, so a phone that merely comes
// back to the foreground used to keep retrying a dead address forever with
// no way out but killing the process. Re-evaluate on foreground return and
// on `online`, but only while disconnected (never interrupt a live session)
// and never while a retry is already in flight.
const reevaluateOnForeground = () => {
  if (document.visibilityState !== 'visible') return
  const s = useAuthStore.getState()
  if (s.phase === 'disconnected' && !s.busy) void s.retryConnection()
  else if (s.phase === 'ready') {
    // The Desktop profile dropdown writes the account `language` server-side.
    // Re-read it on foreground return so a Desktop change reaches the phone
    // without a reinstall, a logout, or clearing app data.
    void fetchMe().then((me) => {
      useAuthStore.setState({ me })
      applyAccountLanguage(me.language)
    }).catch(() => undefined)
  }
}
document.addEventListener('visibilitychange', reevaluateOnForeground)
window.addEventListener('online', reevaluateOnForeground)
// DIAG: log every phase change to WebView console (visible via remote debug / logcat)
useAuthStore.subscribe((s, prev) => { if (s.phase !== prev.phase) console.log('[AUTH] PHASE', prev.phase, '→', s.phase) })
// Directory + previews refresh whenever we reach `ready`; presence lives with
// the session too — its credentials are the access token, so a logout or an
// expired session must close the socket instead of being refused forever.
useAuthStore.subscribe((s, prev) => {
  if (s.phase === prev.phase) return
  if (s.phase === "ready") {
    void useAgentStore.getState().refreshInbox()
    startPresence()
  } else if (prev.phase === "ready") {
    stopPresence()
  }
})

const el = document.getElementById('root')
if (!el) throw new Error('#root not found')
createRoot(el).render(
  <StrictMode>
    <App />
  </StrictMode>,
)
