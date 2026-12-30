/**
 * The real Gateway transport. Split from `chatStore` so the store stays a
 * pure state machine (and therefore testable without HTTP).
 *
 * BOUNDARY NOTE (ADR-009 §5): the mobile app NEVER reads the agent's
 * install_path, workspace, or private data off the local filesystem. Every
 * byte of agent-private content arrives through these HTTP calls. That is
 * not a stylistic preference — since ADR-055 `install_path` is node-local,
 * a filesystem shortcut would work on one machine and 5xx the moment the
 * Gateway and Node live on different hosts.
 *
 * AUTH (v1.1 §7): the Gateway is the only server; every call except
 * `/api/status` and `/api/auth/*` carries the Bearer access token. A 401
 * rotates the token pair exactly once (single-flight, so parallel 401s
 * cannot double-rotate and trip the Gateway's reuse detection) and replays
 * the request; a failed rotation reports `sessionExpired` and the app
 * returns to the login screen. Same ladder as Desktop's `authFetch`.
 */

import { t as tr } from '../i18n'
import { newId } from './id'
import type { ChatTransport } from '../stores/chatStore'
import type { ChatAddress } from '../stores/chatSessionStore'
import type {
  AccountMe,
  AgentRow,
  BotInbox,
  BotInboxRow,
  ChatBlockEntry,
  ChatMessage,
  ChatMessagesPage,
  ChatSessionInfo,
  ConversationEntry,
  DirectoryEntry,
  GatewayStatus,
  LiveStatus,
  MessagesPage,
  MessagesWindow,
  NodeRow,
  SessionDetail,
  SessionInfo,
  SessionSnapshot,
  SessionRow,
  SessionsPage,
  SessionVisibility,
  TokenPair,
  UserChatMessage,
  UserChatSummary,
} from './types'

/** Thrown for any non-2xx Gateway response; `status` drives the auth ladder. */
export class GatewayError extends Error {
  constructor(
    readonly status: number,
    readonly body: string,
  ) {
    super(`Gateway ${status}: ${body.slice(0, 200)}`)
    this.name = 'GatewayError'
  }
}

/** Everything the transport needs from the auth layer, injected at boot so
 *  this module never imports a store (keeps the dependency one-directional). */
export interface AuthBridge {
  baseUrl(): string
  accessToken(): string | null
  /** Rotate the pair. Resolve with the new access token, or null on failure. */
  refresh(): Promise<string | null>
  /** Rotation failed: the session is gone. */
  sessionExpired(): void
}

let auth: AuthBridge | null = null

export function setAuthBridge(a: AuthBridge): void {
  auth = a
}

/**
 * HTTP request timeouts. A WiFi/network switch makes a fetch to the old
 * Gateway IP hang at the OS TCP-connect layer (~20-30s) before it finally
 * errors, which is far too long to leave the user staring at a stale screen
 * before the reconnect UI appears. The Gateway is a same-LAN self-hosted
 * service, so a healthy request lands in <100ms and these short ceilings
 * never false-trigger:
 *   - PROBE: boot / connect / login / retry path — fail fast so `disconnected`
 *     shows within seconds of a network switch.
 *   - REQUEST: authenticated business calls once `ready` (a slightly longer
 *     leash for real payload work).
 */
const PROBE_TIMEOUT_MS = 5_000
const REQUEST_TIMEOUT_MS = 10_000

/** AbortSignal with a timeout, degrading to no signal when unsupported. */
function timeoutSignal(ms: number): AbortSignal | undefined {
  return typeof AbortSignal !== 'undefined' && 'timeout' in AbortSignal
    ? AbortSignal.timeout(ms)
    : undefined
}

/**
 * One line per probe attempt, in logcat as `chromium: [NET] …`.
 *
 * This probe is what decides "disconnected", and its failures are intermittent
 * (a phone's Wi-Fi power save drops the LAN link for a few seconds), so the log
 * has to be enough on its own — nobody can reproduce it on demand. Three facts
 * separate the causes: ELAPSED (a timeout at `PROBE_TIMEOUT_MS` means the
 * request left the phone and nothing answered; a same-tick failure means the
 * WebView refused to send at all), `onLine` (whether the OS told the WebView it
 * has a network), and the resolved URL (a stale host looks exactly like a dead
 * route).
 */
function netLog(label: string, url: string, ms: number, err?: unknown): void {
  const onLine = typeof navigator !== 'undefined' ? navigator.onLine : '?'
  if (!err) {
    console.log(`[NET] ${label} ok ${ms}ms onLine=${onLine} url=${url}`)
    return
  }
  const name = (err as { name?: string })?.name ?? typeof err
  const msg = (err as { message?: string })?.message ?? String(err)
  console.log(`[NET] ${label} FAILED ${ms}ms name=${name} msg=${msg} onLine=${onLine} url=${url}`)
}

/** Public for the onboarding screens (they probe before any bridge exists). */
export async function probeStatus(baseUrl: string): Promise<GatewayStatus> {
  const url = `${trim(baseUrl)}/api/status`
  const t0 = Date.now()
  try {
    const res = await fetch(url, {
      headers: { Accept: 'application/json' },
      signal: timeoutSignal(PROBE_TIMEOUT_MS),
    })
    netLog('probe', url, Date.now() - t0, res.ok ? undefined : new GatewayError(res.status, ''))
    if (!res.ok) throw new GatewayError(res.status, await res.text().catch(() => ''))
    return (await res.json()) as GatewayStatus
  } catch (e) {
    if (!(e instanceof GatewayError)) netLog('probe', url, Date.now() - t0, e)
    throw e
  }
}

export async function loginRequest(baseUrl: string, username: string, password: string): Promise<TokenPair> {
  const res = await fetch(`${trim(baseUrl)}/api/auth/login`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ username, password }),
    signal: timeoutSignal(PROBE_TIMEOUT_MS),
  })
  if (!res.ok) throw new GatewayError(res.status, await res.text().catch(() => ''))
  return (await res.json()) as TokenPair
}

export async function refreshRequest(baseUrl: string, refreshToken: string): Promise<TokenPair> {
  const res = await fetch(`${trim(baseUrl)}/api/auth/refresh`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ refresh_token: refreshToken }),
    signal: timeoutSignal(REQUEST_TIMEOUT_MS),
  })
  if (!res.ok) throw new GatewayError(res.status, await res.text().catch(() => ''))
  return (await res.json()) as TokenPair
}

export async function logoutRequest(baseUrl: string, refreshToken: string): Promise<void> {
  await fetch(`${trim(baseUrl)}/api/auth/logout`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ refresh_token: refreshToken }),
    signal: timeoutSignal(REQUEST_TIMEOUT_MS),
  }).catch(() => undefined) // best-effort: a dead token is not an error here
}

/**
 * 方案③：凭桌面二维码里的一次性配对票据换取一套新 token。公开端点（调用方
 * 尚无 token pair），仿 loginRequest：直接 POST、不走 401 旋转阶梯。票据过期/
 * 已兑换会得到 401 GatewayError，由调用方回退到登录/重新扫码。
 */
export async function redeemPairing(baseUrl: string, pairingToken: string): Promise<TokenPair> {
  const res = await fetch(`${trim(baseUrl)}/api/auth/pair/redeem`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ pairing_token: pairingToken }),
    signal: timeoutSignal(PROBE_TIMEOUT_MS),
  })
  if (!res.ok) throw new GatewayError(res.status, await res.text().catch(() => ''))
  return (await res.json()) as TokenPair
}

function trim(u: string): string {
  return u.replace(/\/+$/, '')
}

/**
 * One authenticated request with the 401→refresh→replay ladder, returning the
 * raw `Response`.
 *
 * Split from `req` because not every authenticated GET is JSON: attachment
 * bytes are bearer-guarded too (a bare `<img src>` or `<a href>` cannot send
 * the header), so the bytes path needs the same rotation ladder without the
 * JSON envelope handling. One ladder, two readers.
 */
async function authedFetch(
  path: string,
  init: { method?: string; headers?: Record<string, string>; body?: BodyInit } = {},
): Promise<Response> {
  const a = auth
  if (!a) throw new Error('auth bridge not installed')
  const send = async (token: string | null): Promise<Response> => {
    const headers: Record<string, string> = { ...init.headers }
    if (token) headers.Authorization = `Bearer ${token}`
    return fetch(`${trim(a.baseUrl())}${path}`, {
      method: init.method ?? 'GET',
      headers,
      body: init.body,
      signal: timeoutSignal(REQUEST_TIMEOUT_MS),
    })
  }

  let res = await send(a.accessToken())
  if (res.status === 401) {
    // Single-flight lives in the bridge (authStore); awaiting it here also
    // dedupes PARALLEL 401s into one rotation. Re-send through the bridge
    // rather than a captured token: the rotation that answered our 401 may
    // itself have been triggered by an earlier request.
    const rotated = await a.refresh()
    if (!rotated) {
      a.sessionExpired()
      throw new GatewayError(401, 'session expired')
    }
    res = await send(a.accessToken())
  }
  return res
}

/**
 * One authenticated request with the 401→refresh→replay ladder.
 * `path` must start with `/api`.
 */
async function req<T>(method: string, path: string, body?: unknown): Promise<T> {
  const res = await authedFetch(path, {
    method,
    headers: {
      Accept: 'application/json',
      ...(body === undefined ? {} : { 'Content-Type': 'application/json' }),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  if (!res.ok) throw new GatewayError(res.status, await res.text().catch(() => ''))
  if (res.status === 204) return undefined as T
  // Some accepted responses (e.g. 202 on send) carry no body.
  const text = await res.text()
  if (!text) return undefined as T
  return JSON.parse(text) as T
}

/**
 * One multipart POST with BYTE PROGRESS.
 *
 * `fetch` cannot report upload progress at all (its body is handed over
 * wholesale), and Desktop's chunked route — the other way to a progress bar —
 * needs `crypto.subtle` for the content hash, which is unavailable outside a
 * secure context: this app talks to a LAN gateway over plain http. XHR's
 * `upload.onprogress` is the one mechanism that works on both, so the upload
 * path is deliberately not on the same `authedFetch` ladder as the JSON ones.
 *
 * The 401 rung is kept by hand: refresh once through the bridge and re-send.
 * A second 401 is a dead session, reported as such.
 */
/** A stalled upload is reported, not waited on forever. 5 minutes is far past
 *  any LAN transfer of the app's size ceiling and short enough that a dead
 *  socket does not leave a chip spinning. */
const UPLOAD_TIMEOUT_MS = 5 * 60 * 1000

function xhrUpload<T>(
  path: string,
  form: FormData,
  onProgress?: (sent: number) => void,
  signal?: AbortSignal,
): Promise<T> {
  const send = (token: string | null, allowRetry: boolean): Promise<T> =>
    new Promise<T>((resolve, reject) => {
      if (signal?.aborted) {
        reject(new DOMException('aborted', 'AbortError'))
        return
      }
      const base = auth?.baseUrl()
      if (!base) {
        reject(new Error('auth bridge not installed'))
        return
      }
      const xhr = new XMLHttpRequest()
      xhr.open('POST', `${trim(base)}${path}`)
      if (token) xhr.setRequestHeader('Authorization', `Bearer ${token}`)
      // Generous: an upload of a few dozen MB over the LAN is slow, not stuck.
      // The handler exists so a hung socket reports instead of spinning forever.
      xhr.timeout = UPLOAD_TIMEOUT_MS
      // No Content-Type: the browser must generate the multipart boundary.
      xhr.upload.onprogress = (e) => {
        if (e.lengthComputable) onProgress?.(e.loaded)
      }
      const settle = (fn: () => void) => {
        signal?.removeEventListener('abort', onAbort)
        fn()
      }
      xhr.onload = () => {
        if (xhr.status === 401 && allowRetry && auth) {
          void auth
            .refresh()
            .then((rotated) => {
              if (!rotated) {
                auth?.sessionExpired()
                settle(() => reject(new GatewayError(401, 'session expired')))
                return
              }
              resolve(send(rotated, false))
            })
            .catch(reject)
          return
        }
        if (xhr.status < 200 || xhr.status >= 300) {
          // A gateway error page is not a chip caption: keep the head of it.
          const detail = (xhr.responseText ?? '').slice(0, 160)
          settle(() => reject(new GatewayError(xhr.status, detail)))
          return
        }
        try {
          const parsed = JSON.parse(xhr.responseText) as T
          settle(() => resolve(parsed))
        } catch {
          settle(() => reject(new GatewayError(xhr.status, 'upload reply was not JSON')))
        }
      }
      xhr.onerror = () => settle(() => reject(new GatewayError(0, 'network error')))
      xhr.ontimeout = () => settle(() => reject(new GatewayError(0, 'upload timed out')))
      const onAbort = () => xhr.abort()
      signal?.addEventListener('abort', onAbort)
      xhr.send(form)
    })

  return send(auth?.accessToken() ?? null, true)
}

/**
 * `POST /api/chat-sessions/{id}/files` — upload one attachment into a Chat
 * session's `files/` dir (design 27 §4.2.1). The id it returns is what a send
 * puts in `attachment_ids`: the bytes land once, every mentioned agent pulls
 * them against the shared row.
 *
 * The runtime answers with its own field names (`document_id` / `format` /
 * `size_bytes`); they are normalized here so no screen has to know that the
 * two channels describe one concept twice.
 */
export async function uploadChatAttachment(
  chatSessionId: string,
  file: File,
  onProgress?: (sent: number) => void,
  signal?: AbortSignal,
): Promise<{ id: string; name: string; size: number }> {
  const form = new FormData()
  form.append('file', file)
  const a = await xhrUpload<{ document_id: string; filename: string; size_bytes: number }>(
    `/api/chat-sessions/${encodeURIComponent(chatSessionId)}/files`,
    form,
    onProgress,
    signal,
  )
  return { id: a.document_id, name: a.filename, size: a.size_bytes }
}

/**
 * `GET /api/chat-sessions/{id}/files/{attachment_id}` — one chat attachment's
 * bytes, or its thumbnail sidecar with `thumb`.
 *
 * Session-routed, not account-routed: a group chat has no single `userId` to
 * scope the account route by (the same reason Desktop's `downloadChatAttachment`
 * gained a session twin). `GatewayError` on any non-2xx so the caller can tell
 * "the blob is gone" (404, a migrated row) from "network down".
 */
export async function fetchChatAttachmentBlob(
  chatSessionId: string,
  attachmentId: string,
  opts?: { thumb?: boolean },
): Promise<Blob> {
  const q = opts?.thumb ? '?thumb=1' : ''
  const res = await authedFetch(
    `/api/chat-sessions/${encodeURIComponent(chatSessionId)}/files/${encodeURIComponent(attachmentId)}${q}`,
  )
  if (!res.ok) throw new GatewayError(res.status, await res.text().catch(() => ''))
  return res.blob()
}

/**
 * `GET /api/users/{me}/chats/{chatId}/files/{attachment_id}` — one attachment's
 * bytes from a 1:1 human thread. The users service owns its own blob store
 * (a chat session's `files/` dir is a different one), so a thread's photo has a
 * different route, not a different shape: `?thumb=1` and the
 * `Content-Disposition: attachment` + `nosniff` guarding are the same contract.
 */
export async function fetchUserChatAttachmentBlob(
  me: string,
  chatId: string,
  attachmentId: string,
  opts?: { thumb?: boolean },
): Promise<Blob> {
  const q = opts?.thumb ? '?thumb=1' : ''
  const res = await authedFetch(
    `/api/users/${encodeURIComponent(me)}/chats/${encodeURIComponent(chatId)}/files/${encodeURIComponent(attachmentId)}${q}`,
  )
  if (!res.ok) throw new GatewayError(res.status, await res.text().catch(() => ''))
  return res.blob()
}

/* ------------------------------------------------------------------ */
/* Directory                                                          */
/* ------------------------------------------------------------------ */

/**
 * `GET /api/agents?with_inbox=1` — the directory, with each bot's newest
 * session folded in.
 *
 * The flag is unconditional on purpose. Without it an inbox row could only be
 * titled by asking every bot's Runtime for its session list, which is one
 * request per bot to draw one screen; the Gateway answers it instead from a
 * cache it already holds (no per-agent round trip on its side either). The
 * field is omitted from the payload when the Gateway has heard nothing for an
 * agent, so a caller that ignores it sees exactly the response it saw before.
 */
export async function fetchAgents(): Promise<AgentRow[]> {
  return req<AgentRow[]>('GET', '/api/agents?with_inbox=1')
}

/** Wire snapshot → the row's shape (epoch ms, title always a string). */
export function mapBotInbox(r: BotInboxRow): BotInbox {
  return {
    session_id: r.session_id,
    title: r.title ?? '',
    updated_at: isoToMs(r.updated_at),
  }
}

/**
 * `GET /api/nodes` — the node topology for the inbox's per-node grouping.
 * The server already applies the ADR-087 `can_view` filter and prunes machine
 * metadata for non-managers, so the client renders this verbatim and never
 * derives visibility itself (ADR-087 D8 single source of truth).
 */
export async function fetchNodes(): Promise<NodeRow[]> {
  return req<NodeRow[]>('GET', '/api/nodes')
}

/**
 * `POST /api/agents/{id}/start` — wake a stopped agent (ADR-087: `start` is
 * `Op::Use`, so even a guest may wake an agent it can already see). Idempotent
 * server-side (fast 200 when already online). `agentId` is the INSTANCE id —
 * same key the directory row uses. Resolves when the command is accepted; the
 * Runtime's `alive` verdict arrives a moment later over MQTT, so callers that
 * must confirm startup re-read the directory.
 */
export async function startAgent(agentId: string): Promise<void> {
  // The handler extracts `Json<StartAgentRequest>` — a bodyless POST is a 415
  // (Unsupported Media Type). `StartAgentRequest` is `#[serde(default)]`, so
  // an explicit `{ dev_mode: false }` both sets Content-Type and parses.
  await req<void>('POST', `/api/agents/${agentId}/start`, { dev_mode: false })
}

/**
 * `POST /api/nodes/enrollment-tokens` — mint a one-time enrollment token and
 * return its plaintext (shown once; the Gateway keeps only the sha256).
 *
 * `nodeId` binds the token to that node: the pairing flow mints for the exact
 * node whose QR was scanned, and the Gateway then refuses it for any other
 * node. Omit it for the operator case (a token any node may redeem).
 */
export async function mintNodeEnrollmentToken(nodeId?: string, ttlSeconds = 3600): Promise<string> {
  const body = nodeId ? { node_id: nodeId, ttl_seconds: ttlSeconds } : { ttl_seconds: ttlSeconds }
  const r = await req<{ token: string }>('POST', '/api/nodes/enrollment-tokens', body)
  return r?.token ?? ''
}

export async function fetchDirectory(): Promise<DirectoryEntry[]> {
  const r = await req<{ users: DirectoryEntry[] }>('GET', '/api/users/directory')
  return r.users ?? []
}

export async function fetchMe(): Promise<AccountMe> {
  return req<AccountMe>('GET', '/api/auth/me')
}

/* ------------------------------------------------------------------ */
/* Sessions & messages                                                */
/* ------------------------------------------------------------------ */

/** ISO timestamps → epoch ms, 0 when unparseable (never NaN into a store). */
function isoToMs(ts: string | null | undefined): number {
  if (!ts) return 0
  const n = Date.parse(ts)
  return Number.isFinite(n) ? n : 0
}

export function mapSessionRow(r: SessionRow): SessionInfo {
  return {
    session_id: r.session_id,
    title: r.title ?? tr('新会话'),
    can_write: r.can_write,
    visibility: r.visibility ?? 'public',
    updated_at: isoToMs(r.last_active_at),
    message_count: r.message_count,
    is_active: r.is_active,
  }
}

export async function fetchSessions(agentId: string, page: number): Promise<{ items: SessionInfo[]; hasMore: boolean }> {
  const r = await req<SessionsPage>('GET', `/api/agents/${agentId}/sessions?page=${page}&size=20`)
  return { items: (r.sessions ?? []).map(mapSessionRow), hasMore: (r.page ?? page) < (r.total_pages ?? page) }
}

/**
 * ADR-106 D7: the second level of the `@` — the execution sessions THIS Chat may
 * address, read off the node that hosts the agent.
 *
 * The same listing as `fetchSessions`, narrowed by `chat_session_id` / `surface`:
 * the narrowing is the Runtime's permission rule (a 1:1 lists this chat's runs
 * plus the human's own hand-started ones, never finished work), so it runs
 * server-side and BEFORE pagination — `hasMore` walks only what is legal to
 * name here. One list, one filter: a second endpoint would be the same question
 * asked twice, with two answers that can drift.
 */
export async function fetchChatSessions(
  agentId: string,
  chatSessionId: string,
  surface: 'direct' | 'group',
  page: number,
): Promise<{ items: SessionInfo[]; hasMore: boolean }> {
  if (!agentId || !chatSessionId) return { items: [], hasMore: false }
  const query = new URLSearchParams({
    page: String(page),
    size: '20',
    chat_session_id: chatSessionId,
    surface,
  })
  const r = await req<SessionsPage>(
    'GET',
    `/api/agents/${encodeURIComponent(agentId)}/sessions?${query}`,
  )
  return { items: (r.sessions ?? []).map(mapSessionRow), hasMore: (r.page ?? page) < (r.total_pages ?? page) }
}

/**
 * Conversation JSONL → chat bubbles. user/assistant render as text bubbles;
 * `tool_call` / `tool_result` / `thought` are emitted with a payload type tag
 * so `foldToolCalls` can group them into ExploreBlock. `system` / `compaction`
 * / `metadata.internal` entries are skipped.
 */
export function mapConversationEntries(entries: ConversationEntry[]): ChatMessage[] {
  const out: ChatMessage[] = []
  for (const e of entries) {
    if (e.kind === 'compaction') continue
    const internal = (e.metadata as { internal?: boolean } | undefined)?.internal === true
    if (internal) continue
    // Explore stubs are detected BEFORE role mapping: the row's role is
    // deliberately "assistant" (legacy-safe), `kind` is the discriminator.
    if (e.kind === 'explore_stub') {
      const md = (e.metadata ?? {}) as {
        start?: number; end?: number; raw_count?: number; steps?: number
        tools?: string[]; tools_truncated?: boolean
      }
      out.push({
        id: e.id,
        role: 'assistant',
        content: '',
        created_at: isoToMs(e.ts),
        kind: 'text',
        payload: { type: 'explore_stub' },
        exploreStub: {
          start: md.start ?? 0,
          end: md.end ?? 0,
          rawCount: md.raw_count ?? 0,
          // Version skew: a Runtime without `steps` still described the run —
          // fall back to the coordinate width so the chip keeps a number.
          steps: md.steps ?? md.raw_count ?? 0,
          tools: Array.isArray(md.tools) ? md.tools : [],
          toolsTruncated: md.tools_truncated === true,
        },
      })
      continue
    }
    switch (e.role) {
      case 'user':
      case 'assistant':
        out.push({
          id: e.id,
          role: e.role,
          content: e.content,
          created_at: isoToMs(e.ts),
          kind: 'text',
          // Carried, not derived: the Runtime resolved this from the row's
          // metadata, so no screen here has to know the key or the rule.
          display: e.display,
        })
        break
      case 'tool_call': {
        const md = e.metadata as { tool_name?: string; tool_call_id?: string } | undefined
        out.push({
          id: e.id,
          role: 'assistant',
          content: e.content,
          created_at: isoToMs(e.ts),
          kind: 'text',
          payload: { type: 'tool_call', name: md?.tool_name ?? 'tool', toolCallId: md?.tool_call_id ?? '' },
        })
        break
      }
      case 'tool_result': {
        const md = e.metadata as { tool_name?: string; tool_call_id?: string } | undefined
        out.push({
          id: e.id,
          role: 'assistant',
          content: e.content,
          created_at: isoToMs(e.ts),
          kind: 'text',
          payload: { type: 'tool_result', name: md?.tool_name ?? 'tool', toolCallId: md?.tool_call_id ?? '' },
        })
        break
      }
      case 'thought':
        out.push({
          id: e.id,
          role: 'assistant',
          content: e.content,
          created_at: isoToMs(e.ts),
          kind: 'text',
          payload: { type: 'thought' },
        })
        break
      default:
        // system: not rendered
        break
    }
  }
  return out
}

/**
 * One page of conversation history, in the ADR-050 window model (same
 * contract the Desktop chat store runs on). See `MessagesWindow` in
 * `lib/types.ts` — offset/limit/total are raw-entry counts.
 */
export async function fetchMessages(
  agentId: string,
  sessionId: string,
  opts?: { offset?: number; limit?: number },
): Promise<MessagesWindow> {
  // ADR-050: `tail=true` anchors the window to the LAST `limit` raw entries
  // (initial load — the caller does not know `total` yet). A page fetch
  // passes an explicit forward offset instead: entries [offset, offset+limit).
  const params = new URLSearchParams()
  params.set('limit', String(opts?.limit ?? 100))
  // t-01412679: ask for the explore-stub projection. Bubbles arrive with
  // their full text; every contiguous thought / tool run arrives as ONE row
  // carrying only its metadata, so a page no longer ships every tool result
  // and thought in full. The rows are read on first expand
  // (`fetchMessageDetail`).
  params.set('groups', 'stub')
  if (opts?.offset === undefined) params.set('tail', 'true')
  else params.set('offset', String(opts.offset))
  const r = await req<MessagesPage>('GET', `/api/agents/${agentId}/sessions/${sessionId}/messages?${params}`)
  return {
    messages: mapConversationEntries(r.messages ?? []),
    offset: r.offset ?? 0,
    limit: r.limit ?? 0,
    total: r.total ?? 0,
  }
}

/**
 * The raw rows behind one explore stub (t-01412679):
 * `GET .../messages/detail?start&end`, the stub's own coordinates. The
 * Runtime caps the span per request (`MESSAGE_DETAIL_MAX_SPAN`, a hard 400),
 * so the caller slices.
 */
export async function fetchMessageDetail(
  agentId: string,
  sessionId: string,
  start: number,
  end: number,
): Promise<ChatMessage[]> {
  const params = new URLSearchParams({ start: String(start), end: String(end) })
  const r = await req<{ messages: ConversationEntry[] }>(
    'GET',
    `/api/agents/${agentId}/sessions/${sessionId}/messages/detail?${params}`,
  )
  // Stub rows never come back here (the range addresses raw rows only); the
  // filter is a guard, not a rule.
  return mapConversationEntries(r.messages ?? []).filter((m) => !m.exploreStub)
}

export async function fetchSessionDetail(agentId: string, sessionId: string): Promise<SessionDetail> {
  return req<SessionDetail>('GET', `/api/agents/${agentId}/sessions/${sessionId}`)
}

/** `live_state.status` — the only field the poll loop consumes (§8). */
export function extractStatus(d: SessionDetail): LiveStatus | null {
  const raw = d.live_state?.status
  if (!raw || typeof raw !== 'object' || typeof (raw as LiveStatus).status !== 'string') return null
  return raw as LiveStatus
}

/**
 * The poll primitive: status + the authoritative `meta.message_count`.
 * The count makes freshness detection stateless — a turn that starts and
 * finishes between two ticks still changes the count, so no transition can
 * be missed (v1.1 §8; fixes the fast-reply reload race).
 */
export function extractSnapshot(d: SessionDetail): SessionSnapshot {
  return { status: extractStatus(d), messageCount: d.meta?.message_count ?? null }
}

/**
 * Unverified JWT payload claims — CLIENT-SIDE USE ONLY (MQTT CONNECT
 * username + expiry check). The broker verifies the token itself; nothing
 * security-relevant is decided from these claims.
 */
export function tokenClaims(jwt: string): { sub?: string; exp?: number } {
  try {
    const part = jwt.split('.')[1]
    if (!part) return {}
    const json = JSON.parse(atob(part.replace(/-/g, '+').replace(/_/g, '/'))) as Record<string, unknown>
    return {
      sub: typeof json.sub === 'string' ? json.sub : undefined,
      exp: typeof json.exp === 'number' ? json.exp : undefined,
    }
  } catch {
    return {}
  }
}

/** Sends a user message; resolves with the client-generated message id so
 *  the store can key the optimistic bubble and its retry.
 *
 *  `command` is the same wire field the desktop chat panel uses for the
 *  active skill name (SendMessageBody.command is documented as "slash-
 *  command name only; the Runtime resolves it against the agent's
 *  SkillRegistry, client-supplied instructions are ignored"). When the
 *  composer skill picker selects one, mobile passes the skill name here so
 *  the next user message arrives with `command: "weekly-report"` and the
 *  runtime injects that skill's instructions. Absent = no skill.
 *
 *  A message typed in an execution view belongs to that session and to nothing
 *  else: it is NOT mirrored into the Chat session the execution session is
 *  bound to. The mirror is what used to force a delivery pin
 *  (`for_execution_session`) so the copy written to the transcript would not be
 *  re-routed into a NEW execution session; with the mirror gone this write is
 *  the only path, and the id minted here is the one row it reconciles on. */
export async function sendMessage(
  agentId: string,
  sessionId: string,
  content: string,
  command?: string,
  /** One-step send (ADR-044 §4.5): `true` aborts the run this message lands
   *  on. Desktop's composer has always done this; absent = the Runtime decides
   *  from the turn's origin. */
  interrupt?: boolean,
): Promise<string> {
  const messageId = newId()
  await req('POST', `/api/agents/${agentId}/sessions/${sessionId}/messages`, {
    content,
    message_id: messageId,
    command: command ?? '',
    ...(interrupt ? { interrupt: true } : {}),
  })
  return messageId
}

/** `POST .../sessions/{sid}/stop` — interrupt the current generation
 *  (Desktop `session-control.stopSession`). The HTTP twin of the old MQTT
 *  `stop`; the Runtime answers with a `Stopped` row, so the surface settles
 *  through the transcript, not through a local flag. */
export async function stopSession(
  agentId: string,
  sessionId: string,
  reason = 'user_requested',
): Promise<void> {
  await req<void>('POST', `/api/agents/${agentId}/sessions/${sessionId}/stop`, { reason })
}

export async function sendApproval(agentId: string, sessionId: string, requestId: string, approved: boolean): Promise<void> {
  await req('POST', `/api/agents/${agentId}/sessions/${sessionId}/approval`, {
    request_id: requestId,
    approved,
  })
}

/** Answer an `ask_user_question` prompt (Desktop parity: lib/session-control). */
export async function sendAnswer(agentId: string, sessionId: string, requestId: string, answer: string): Promise<void> {
  await req('POST', `/api/agents/${agentId}/sessions/${sessionId}/answer`, {
    request_id: requestId,
    answer,
  })
}

/* ------------------------------------------------------------------ */
/* User-to-user chat (ADR-076 §决策 8)                                 */
/* ------------------------------------------------------------------ */

/**
 * Canonical 1:1 chat id: the two user ids sorted and joined by `__`.
 * Mirrors `acowork-user::chat::chat_id` — the sort is a bytewise compare on
 * the server, and ids are ASCII UUIDs, so JS's default sort agrees. A
 * non-canonical id is a 404 on the server, never a different conversation.
 */
export function userChatId(a: string, b: string): string {
  return [a, b].sort()[0] === a ? `${a}__${b}` : `${b}__${a}`
}

/**
 * The per-account wake-up topic — the client-side twin of
 * `acowork_core::mqtt_proto::user_chat_changed_topic`, keyed by account id only
 * (never the thread, so a subscription cannot name who I talk to).
 *
 * It carries an EMPTY payload: the embedded broker has no subscription-level
 * ACL, so anything naming the peer or the `chat_id` would be readable by every
 * other account — `chat_id` is literally the two account ids joined, i.e. the
 * social graph. The topic is a doorbell; the HTTP read below is the truth.
 */
export function userChatChangedTopic(me: string): string {
  return `acowork/users/${me}/chat/changed`
}

export async function fetchUserChats(me: string): Promise<UserChatSummary[]> {
  const r = await req<{ chats: UserChatSummary[] }>('GET', `/api/users/${me}/chats`)
  return r.chats ?? []
}

/**
 * One page of a 1:1 chat; `offset` counts BACK from the newest message, so
 * the page is always the newest `limit` items in chronological order.
 *
 * `total` is the thread's full message count and is the reason this returns
 * the envelope instead of the array: the wake-up signal is empty by design
 * (no `chat_id`, no body — the embedded broker has no subscription ACL), so
 * the difference between the server's count and what we hold is the ONLY way
 * a client learns that something arrived and how much of it. That is what
 * lets a refresh append a tail instead of replacing the window the user is
 * reading.
 *
 * `null` means the server gave no count (older build): the caller must fall
 * back to replacing the whole window rather than guessing a delta.
 */
export async function fetchUserMessages(
  me: string,
  chatId: string,
  limit = 50,
): Promise<{ messages: UserChatMessage[]; total: number | null }> {
  const r = await req<{ messages: UserChatMessage[] | null; total?: number }>(
    'GET',
    `/api/users/${me}/chats/${chatId}/messages?offset=0&limit=${limit}`,
  )
  const messages = r.messages ?? []
  return { messages, total: typeof r.total === 'number' ? r.total : null }
}

/** Returns the stored message so the caller can append it without a refetch.
 *  `attachmentIds` are ids already uploaded into this thread's `files/` dir
 *  (`uploadUserChatAttachment`) — the channel stores them on the row. */
export async function sendUserMessage(
  me: string,
  chatId: string,
  body: string,
  attachmentIds?: string[],
): Promise<UserChatMessage> {
  return req<UserChatMessage>('POST', `/api/users/${me}/chats/${chatId}/messages`, {
    body,
    ...(attachmentIds && attachmentIds.length > 0 ? { attachments: attachmentIds } : {}),
  })
}

/** `POST /api/users/{me}/chats/{chatId}/files` — upload one attachment into a
 *  1:1 human thread (the users channel owns its own blobs; a chat session is a
 *  different store). Same byte-progress contract as {@link uploadChatAttachment}. */
export async function uploadUserChatAttachment(
  me: string,
  chatId: string,
  file: File,
  onProgress?: (sent: number) => void,
  signal?: AbortSignal,
): Promise<{ id: string; name: string; size: number }> {
  const form = new FormData()
  form.append('file', file)
  const a = await xhrUpload<{ id: string; filename: string; size: number }>(
    `/api/users/${encodeURIComponent(me)}/chats/${encodeURIComponent(chatId)}/files`,
    form,
    onProgress,
    signal,
  )
  return { id: a.id, name: a.filename, size: a.size }
}

export async function markUserChatRead(me: string, chatId: string): Promise<void> {
  await req<void>('POST', `/api/users/${me}/chats/${chatId}/read`)
}

/* ------------------------------------------------------------------ */
/* Chat sessions — the unified surface (design 27 §6.5, plan Wave 5.5)  */
/* ------------------------------------------------------------------ */

/**
 * The caller's default 1:1 Chat session with `agentId`, created on first
 * call (idempotent server-side: `GET /api/chat-sessions/default?pair=`).
 * The agent is addressed by instance id — the same value the inbox lists.
 */
export async function fetchDefaultChatSession(agentId: string): Promise<ChatSessionInfo> {
  return req<ChatSessionInfo>(
    'GET',
    `/api/chat-sessions/default?pair=${encodeURIComponent(agentId)}`,
  )
}

/**
 * `GET /api/chat-sessions/{me}` — every Chat session this account is a
 * participant of, with the caller's unread counts and preview context
 * (design 27 §4.4/§4.6). The group inbox reads this; the 1:1 pair session
 * stays on `fetchDefaultChatSession` (the pair rule is idempotent-resolve,
 * not list-scan). The kinds arrive mixed (`agent_user`, `project_group`,
 * `user_group`, `user_user`) — the caller filters, same as Desktop's
 * `projectGroupStore`.
 */
export async function fetchMyChatSessions(me: string): Promise<ChatSessionInfo[]> {
  return req<ChatSessionInfo[]>(
    'GET',
    `/api/chat-sessions/${encodeURIComponent(me)}`,
  )
}

/**
 * One page of a Chat session. `offset` counts BACK from the newest row, so
 * `offset=0` is the newest window in ascending order and `offset=loaded`
 * is the next-older page — identical to Desktop's `chatSessionStore` paging.
 */
export async function fetchChatMessages(
  chatSessionId: string,
  offset: number,
  limit = 50,
): Promise<ChatMessagesPage> {
  return req<ChatMessagesPage>(
    'GET',
    `/api/chat-sessions/${encodeURIComponent(chatSessionId)}/messages?offset=${offset}&limit=${limit}`,
  )
}

/** What answering a card would send, resolved by the service (design 31 §7.2,
 *  ADR-106 D6). Names match the wire; the store maps them to the picker's. */
export interface CardAnswerFacts {
  agentId: string
  messageId: string
  text: string
  attachmentIds: string[]
  /** ADR-137 D7: present only for a routing card — the bot it proposed. */
  targetAgentId?: string
}

/** `gone` = the row can never stand in for an answer any more (not a card, its
 *  origin unreadable, or a session the caller is not in); `already_answered` =
 *  a round settled the question, so the card is merely spent. */
export type CardAnswerLookup =
  | { ok: true; facts: CardAnswerFacts }
  | { ok: false; reason: 'already_answered' | 'gone' }

/**
 * `GET /api/chat-sessions/{id}/messages/{card_id}/answer` — the words the human
 * already wrote, plus the card's coordinates.
 *
 * Why the service and not the loaded window: the row the card asks about can be
 * far outside it, and mobile is not virtualized — a surface that rebuilt the
 * utterance from what it had rendered made an old card's buttons dead. Uses
 * `authedFetch` (not `req`) because the status IS the answer here: `409` and
 * `404`/`422` are outcomes, not failures.
 */
export async function fetchCardAnswer(
  chatSessionId: string,
  cardMessageId: string,
): Promise<CardAnswerLookup> {
  const res = await authedFetch(
    `/api/chat-sessions/${encodeURIComponent(chatSessionId)}/messages/${encodeURIComponent(cardMessageId)}/answer`,
    { headers: { Accept: 'application/json' } },
  )
  if (res.status === 409) return { ok: false, reason: 'already_answered' }
  if (res.status === 404 || res.status === 422) return { ok: false, reason: 'gone' }
  if (!res.ok) throw new GatewayError(res.status, await res.text().catch(() => ''))
  const v = (await res.json()) as {
    agent_id?: string
    message_id?: string
    text?: string
    attachment_ids?: string[]
    target_agent_id?: string
  }
  return {
    ok: true,
    facts: {
      agentId: v.agent_id ?? '',
      messageId: v.message_id ?? '',
      text: v.text ?? '',
      attachmentIds: v.attachment_ids ?? [],
      ...(v.target_agent_id ? { targetAgentId: v.target_agent_id } : {}),
    },
  }
}

/** `POST /api/chat-sessions/{id}/messages/{card_id}/dismiss` — close a routing
 *  card with "don't" (ADR-137 D7). The service writes the closure row (a refresh
 *  or another device must still see it closed) and rings the participants; only
 *  the person the card was handed to may. `409` = already closed or expired: the
 *  card is spent either way, which is the outcome the tap wanted. */
export async function dismissRouteCard(chatSessionId: string, cardMessageId: string): Promise<void> {
  const res = await authedFetch(
    `/api/chat-sessions/${encodeURIComponent(chatSessionId)}/messages/${encodeURIComponent(cardMessageId)}/dismiss`,
    { method: 'POST' },
  )
  if (!res.ok && res.status !== 409) {
    throw new GatewayError(res.status, await res.text().catch(() => ''))
  }
}

/**
 * The round contents behind the chat's `execution_round` rows
 * (`GET /api/agents/{id}/sessions/{sid}/rounds?ids=` — ADR-106 D4, the
 * `proxy.rs` read path ADR-135 §9.5 returns to). There is no projection cache
 * behind this any more: the read goes straight through the reverse proxy to the
 * Runtime that owns the execution session.
 *
 * Refs are the rows' own coordinate triples (`instance|session|round`), so a
 * window is grouped by session and read once per session — chunked at the
 * Runtime's own batch ceiling rather than rejected.
 *
 * It goes through `req`, not a bare fetch: the read is an ordinary
 * authenticated GET, and the 401 rotation ladder is the app's only one. An
 * empty ref list is answered client-side — asking for nothing must not look
 * like an outage in the transcript.
 */
const ROUND_BATCH_MAX = 64

/** One round as the Runtime's round read answers it. */
interface RoundWire {
  round_id?: string
  found?: boolean
  error?: string
  terminal?: boolean
}

export async function fetchChatBlocks(refs: string[]): Promise<ChatBlockEntry[]> {
  if (refs.length === 0) return []
  const bySession = new Map<string, { instance: string; session: string; rounds: string[] }>()
  for (const ref of refs) {
    const [instance, session, round] = ref.split('|')
    if (!instance || !session || !round) continue
    const key = `${instance}|${session}`
    const held = bySession.get(key) ?? { instance, session, rounds: [] }
    held.rounds.push(round)
    bySession.set(key, held)
  }
  const out: ChatBlockEntry[] = []
  for (const { instance, session, rounds } of bySession.values()) {
    for (let i = 0; i < rounds.length; i += ROUND_BATCH_MAX) {
      out.push(
        ...(await readSessionRounds(instance, session, rounds.slice(i, i + ROUND_BATCH_MAX))),
      )
    }
  }
  return out
}

/**
 * ADR-135 D22: the chat subagent's host session for one user-service Chat log.
 *
 * `null` is a fact, not a failure: a Chat whose rounds run in a primary
 * execution session (the common 1:1 case) answers 404 here, and so does an
 * agent whose subagent host is not enabled. Both mean "no host to read".
 */
export async function resolveChatHostSession(
  agentId: string,
  chatSessionId: string,
): Promise<string | null> {
  if (!agentId || !chatSessionId) return null
  try {
    const r = await req<{ session_id?: string }>(
      'GET',
      `/api/agents/${encodeURIComponent(agentId)}/subagents/chat/resolve?chat_session_id=${encodeURIComponent(chatSessionId)}`,
    )
    const sid = typeof r?.session_id === 'string' ? r.session_id.trim() : ''
    return sid || null
  } catch {
    return null
  }
}

/**
 * ADR-135 D12 U3: a subagent session's read-only transcript. Its host lives
 * under the subagent SessionManager, so the primary `/sessions/{sid}/messages`
 * path 404s — this is the only read that reaches it. An unreadable session
 * answers `null` (the caller draws "not available", never an empty transcript).
 */
export async function fetchSubagentSessionMessages(
  agentId: string,
  name: string,
  sessionId: string,
): Promise<ChatMessage[] | null> {
  if (!agentId || !name || !sessionId) return null
  try {
    const r = await req<{ messages?: ConversationEntry[] }>(
      'GET',
      `/api/agents/${encodeURIComponent(agentId)}/subagents/${encodeURIComponent(name)}/sessions/${encodeURIComponent(sessionId)}/messages?from_tail=true&limit=100`,
    )
    return mapConversationEntries(r?.messages ?? [])
  } catch {
    return null
  }
}

/** One session's chunk. A failed read is reported per ref as `unreachable` (the
 *  retry affordance) rather than thrown: one dead session must not blank the
 *  other blocks in the window. */
async function readSessionRounds(
  instance: string,
  session: string,
  roundIds: string[],
): Promise<ChatBlockEntry[]> {
  const refOf = (round: string) => `${instance}|${session}|${round}`
  const entry = (
    round: string,
    status: ChatBlockEntry['status'],
    extra?: { detail?: string; projection?: ChatBlockEntry['projection'] },
  ): ChatBlockEntry => ({
    ref: refOf(round),
    agent_instance_id: instance,
    agent_session_id: session,
    round_id: round,
    status,
    ...extra,
  })
  let body: { rounds?: RoundWire[] } | undefined
  try {
    body = await req<{ rounds?: RoundWire[] }>(
      'GET',
      `/api/agents/${encodeURIComponent(instance)}/sessions/${encodeURIComponent(session)}` +
        `/rounds?ids=${roundIds.map(encodeURIComponent).join(',')}`,
    )
  } catch (e) {
    const detail = e instanceof Error ? e.message : String(e)
    return roundIds.map((r) => entry(r, 'unreachable', { detail }))
  }
  const answered = new Map<string, RoundWire>()
  for (const round of body?.rounds ?? []) {
    if (round.round_id) answered.set(round.round_id, round)
  }
  return roundIds.map((round) => {
    const wire = answered.get(round)
    if (!wire || wire.found !== true) {
      return wire?.error
        ? entry(round, 'unreachable', { detail: wire.error })
        : entry(round, 'not_found')
    }
    // `pending` is the only status a surface may re-read (D9).
    return entry(round, wire.terminal ? 'ok' : 'pending', {
      projection: wire as unknown as ChatBlockEntry['projection'],
    })
  })
}

/**
 * `POST /api/intents/chat-message` answers with the row it wrote and whether
 * anybody took it. The id is the durable `message_id` the Gateway assigned to
 * the human's row — the key every outcome row of this turn threads itself to
 * under `meta.in_reply_to`, and therefore the only id the Chat surface may
 * claim an in-flight turn with (ADR-106 D9). `status` is `"delivered"` or
 * `"failed"`: a failed 1:1 delivery writes no receipt into the Chat, so the
 * surface must not wait on one.
 */
export interface ChatSendResponse {
  message_id: string
  status: string
  error_code?: string
  error?: string
}

/**
 * Post one turn into a Chat session. Goes through the intent channel
 * (`POST /api/intents/chat-message`), NOT a session-scoped write: the
 * durable row lands before delivery resolves (design 27 §5.1), so the
 * caller re-reads after the response regardless of the delivery outcome.
 * `inReplyTo` is a REFERENCE ROW's `message_id` — ADR-106 D6 level 1: a turn
 * addressed that way continues exactly that round and never reaches the
 * Chat Router.
 *
 * `address` is the fact the human supplied (D6/D7): the task to continue, or
 * the refusal to continue anything, plus the `message_id` of the row being
 * RE-delivered when a `session_choice` / `confirm_continue` card is answered.
 * Absent = no address, which is what leaves a message on the ladder's lower
 * levels; inventing one here would take the Router's answer away from a turn
 * that needs it.
 */
export async function sendChatMessage(
  me: string,
  chatSessionId: string,
  text: string,
  inReplyTo?: string,
  attachmentIds?: string[],
  address?: ChatAddress,
  /** ADR-046 references picked with "Add to Chat" (`lib/attachedItems.ts`). */
  attachedItems?: unknown[],
  /** One-step send: `true` = take effect now and abort the running turn. */
  interrupt?: boolean,
): Promise<ChatSendResponse> {
  return req<ChatSendResponse>('POST', '/api/intents/chat-message', {
    chat_session_id: chatSessionId,
    from_user: me,
    text,
    in_reply_to: inReplyTo ?? '',
    ...(attachmentIds && attachmentIds.length > 0 ? { attachment_ids: attachmentIds } : {}),
    // Paths, not bytes: the Gateway forwards them into the execution session
    // that takes the turn and keeps only a label on the Chat row.
    ...(attachedItems && attachedItems.length > 0 ? { attached_items: attachedItems } : {}),
    ...(address?.targetSession ? { target_session: address.targetSession } : {}),
    ...(address?.forceNew ? { force_new: true } : {}),
    ...(address?.messageId ? { message_id: address.messageId } : {}),
    ...(interrupt ? { interrupt: true } : {}),
  })
}

/** `POST /api/intents/mentions` response: the ONE `user_message` row's id
 *  (what every outcome threads to), plus one delivery result per target it
 *  woke. `routed: "archived"` carries an empty `results` — nobody was asked. */
export interface MentionSendResponse {
  message_id: string
  routed?: string
  results?: Array<{ target?: string; message_id?: string; status?: string }>
}

/**
 * The group send entry (design 27 §5.3.1, ADR-105): the Gateway writes the
 * ONE `user_message` row and routes a turn per target — so a group send must
 * NOT also post the message.
 *
 * An EMPTY `targets` is the "nobody was addressed" case, and it is a real
 * instruction, not a missing one: the Gateway resolves the group's default
 * responder (or archives the row when the group has none). Routing an
 * un-addressed message is a server decision, not a client one — the same
 * entry serves both, which is what keeps an un-addressed reply from vanishing.
 */
export async function fanoutMentions(
  me: string,
  chatSessionId: string,
  text: string,
  targets: string[],
  attachmentIds?: string[],
  address?: ChatAddress,
  /** See `sendChatMessage` — the group form carries them to EVERY target. */
  attachedItems?: unknown[],
  /** One-step send, group form: declared once for the utterance. */
  interrupt?: boolean,
): Promise<MentionSendResponse> {
  const targetSessions = address?.targetSessions ?? {}
  // A refusal to continue is only ever sent for a target with no address: the
  // two are contradictory instructions, and the Gateway answers the pair with
  // a 400 rather than picking one.
  const forceNewFor = [
    ...(address?.forceNew ? targets : []),
    ...(address?.forceNewFor ?? []),
  ].filter((t) => !targetSessions[t])
  return req<MentionSendResponse>('POST', '/api/intents/mentions', {
    chat_session_id: chatSessionId,
    from_user: me,
    targets,
    text,
    attachment_ids: attachmentIds ?? [],
    ...(attachedItems && attachedItems.length > 0 ? { attached_items: attachedItems } : {}),
    // An empty map is not sent as `{}`-noise: absence of the field is what
    // "the human named no session" means on the wire.
    ...(Object.keys(targetSessions).length > 0 ? { target_sessions: targetSessions } : {}),
    ...(forceNewFor.length > 0 ? { force_new_for: forceNewFor } : {}),
    ...(address?.messageId ? { message_id: address.messageId } : {}),
    ...(interrupt ? { interrupt: true } : {}),
  })
}


/* ------------------------------------------------------------------ */
/* Session list extras (§5.4 visibility)                                */
/* ------------------------------------------------------------------ */

/** `PUT /sessions/{id}/visibility` — one-tap 🌐/🔒 (§5.4). */
export async function setSessionVisibility(agentId: string, sessionId: string, visibility: SessionVisibility): Promise<void> {
  await req<void>('PUT', `/api/agents/${agentId}/sessions/${sessionId}/visibility`, { visibility })
}

/* ── Composer settings — model / reasoning / skill (mobile parity) ──────── */

/** One row of `GET /api/providers`. Provider + accounts + configured model IDs.
 *  Same shape as Desktop's `VaultKeyEntry` (only the fields mobile needs). */
export interface VaultKeyEntry {
  provider: string
  /** Optional human label (e.g. "OpenAI · work"); absent when not set. */
  alias?: string | null
  /** Multi-account support — the same provider may have several API keys. */
  account_id?: string | null
  /** Provider-level model allow-list (overrides `default_model`). */
  models?: string[] | null
  /** Fallback single model when no `models` list is configured. */
  default_model?: string | null
  /** Per-model capability overrides; `default_reasoning_effort` drives the
   *  effort sub-picker's first selection. */
  model_capabilities?: Record<string, { default_reasoning_effort?: string | null }> | null
  /** Last 4 chars of the key — shown in the picker so the user can pick
   *  the right account by preview without exposing the full secret. */
  key_preview?: string | null
}

/** One row from `GET /api/models/{provider}`. The model picker renders
 *  the `id` and uses `reasoning` to decide whether the effort sub-picker
 *  should appear. */
export interface ProviderModel {
  id: string
  tool_call?: boolean | null
  reasoning?: boolean | null
  input_modalities?: string[] | null
  default_reasoning_effort?: string | null
}

/** `GET /api/providers` — providers + accounts + configured model IDs. The
 *  model picker iterates the result, calls `fetchProviderModels` for
 *  each provider, and intersects with `entry.models` to get the actual
 *  selectable list. */
export async function listKeys(): Promise<VaultKeyEntry[]> {
  const r = await req<{ keys?: VaultKeyEntry[] } | VaultKeyEntry[]>('GET', '/api/providers')
  return Array.isArray(r) ? r : (r.keys ?? [])
}

/** `GET /api/models/{provider}` — capabilities for one provider.
 *  Resolves with `{ models: [] }` on failure so a missing catalog row
 *  doesn't kill the whole picker (the row simply has no capabilities). */
export async function fetchProviderModels(provider: string): Promise<{ models: ProviderModel[] }> {
  try {
    return await req<{ models: ProviderModel[] }>('GET', `/api/models/${encodeURIComponent(provider)}`)
  } catch {
    return { models: [] }
  }
}

/** One row from `GET /api/agents/{id}/skills`. The skill picker renders
 *  the name; description is shown in the row's secondary line. */
export interface SkillEntry {
  name: string
  description?: string | null
  /** Whether the skill is currently enabled on the agent. */
  enabled?: boolean | null
  /** Optional metadata the runtime exposes (e.g. version). */
  version?: string | null
}

/** `GET /api/agents/{id}/skills?page=1&size=100` — list skills. Mobile
 *  only needs the name and enabled flag to power the picker; we still
 *  surface description in the row for context. */
export async function fetchSkills(agentId: string): Promise<{ skills: SkillEntry[]; total: number }> {
  return req<{ skills: SkillEntry[]; total: number }>(
    'GET',
    `/api/agents/${encodeURIComponent(agentId)}/skills?page=1&size=100`,
  )
}

/** `PUT /api/agents/{id}/sessions/{sid}/config` — partial config update.
 *  Mobile uses this for the model picker (model/provider/account_id) and
 *  the reasoning-effort picker (reasoning_effort). Absent fields are
 *  untouched, so a one-field PATCH is a single round-trip. */
export async function patchSessionConfig(
  agentId: string,
  sessionId: string,
  patch: {
    model?: string
    provider?: string
    account_id?: string
    reasoning_effort?: string
  },
): Promise<void> {
  await req<void>('PUT', `/api/agents/${agentId}/sessions/${sessionId}/config`, patch)
}

/** `GET /api/agents/{id}/sessions/{sid}/config` — full snapshot of the
 *  session's effective config (backend resolves the persisted → provider
 *  default → null chain, so the value here is what the runtime will use
 *  for the next message). Mobile uses this to badge the "current"
 *  selection in the model / effort pickers so the user sees what they're
 *  switching from before they tap a row. */
export interface SessionConfigSnapshot {
  model?: string | null
  provider?: string | null
  account_id?: string | null
  reasoning_effort?: string | null
  temperature?: number | null
  context_window?: number | null
  title?: string | null
  workspace_id?: string | null
}

export async function fetchSessionConfig(agentId: string, sessionId: string): Promise<SessionConfigSnapshot> {
  return req<SessionConfigSnapshot>('GET', `/api/agents/${agentId}/sessions/${sessionId}/config`)
}

export const httpChatTransport: ChatTransport = {
  async openSession(agentId, sessionId) {
    await req('POST', `/api/agents/${agentId}/sessions/${sessionId}/open`)
  },

  async fetchMessages(agentId, sessionId, opts) {
    return fetchMessages(agentId, sessionId, opts)
  },

  async fetchMessageDetail(agentId, sessionId, start, end) {
    return fetchMessageDetail(agentId, sessionId, start, end)
  },

  async fetchSessions(agentId, page) {
    return fetchSessions(agentId, page)
  },

  async fetchSnapshot(agentId, sessionId) {
    try {
      return extractSnapshot(await fetchSessionDetail(agentId, sessionId))
    } catch (e) {
      // 404 = the session is unknown to this runtime (never opened, or the
      // runtime restarted without it). That is idle, not an outage — the
      // poll loop must not raise the offline banner on it.
      if (e instanceof GatewayError && e.status === 404) return { status: null, messageCount: null }
      throw e
    }
  },

  async send(agentId, sessionId, content, command, interrupt) {
    return sendMessage(agentId, sessionId, content, command, interrupt)
  },

  async approval(agentId, sessionId, requestId, approved) {
    return sendApproval(agentId, sessionId, requestId, approved)
  },

  async answer(agentId, sessionId, requestId, answer) {
    return sendAnswer(agentId, sessionId, requestId, answer)
  },

  async createSession(agentId, title) {
    // visibility: 'private' is the on-disk default per ADR-076
    // create_frontend_session — a new session is nobody's until shared.
    // The create response only carries {session_id, created_at, owner,
    // visibility}; `can_write` is NOT in it, so the store re-reads the
    // authoritative row from page 1 of the list instead of trusting a
    // client-side guess (invariant: backend `can_write` is the only gate).
    const created = await req<{ session_id: string }>('POST', `/api/agents/${agentId}/sessions`, {
      visibility: 'private',
    })
    const { items } = await fetchSessions(agentId, 1)
    const row = items.find((x) => x.session_id === created.session_id)
    if (!row) throw new GatewayError(500, 'created session missing from list')
    // The title is set after creation via the config plane; v1 keeps the
    // runtime default and lets the first user message rename it (Desktop
    // parity), so `title` is only used for the optimistic label.
    void title
    return row
  },

  async deleteSession(agentId, sessionId) {
    await req('DELETE', `/api/agents/${agentId}/sessions/${sessionId}`)
  },
}

/* ------------------------------------------------------------------ */
/* Agent settings drawer (§4.2) — all read-through reverse proxies      */
/* ------------------------------------------------------------------ */

/** `GET /api/agents/{id}/status` — the Runtime's own view of itself. */
export interface AgentStatus {
  agent_id: string
  matches: boolean
  work_dir: string
  pid: number
  latest_session: string | null
  embed_dim: number | null
}

export async function fetchAgentStatus(agentId: string): Promise<AgentStatus> {
  return req<AgentStatus>('GET', `/api/agents/${agentId}/status`)
}

/** `GET .../memory/stats` — counts only; full browsing is Desktop-only (§4.2). */
export interface MemoryStats {
  total_nodes: number
  by_type: Record<string, number>
  by_status: Record<string, number>
  index_health: string
  stored_dim: number
}

export async function fetchMemoryStats(agentId: string): Promise<MemoryStats> {
  return req<MemoryStats>('GET', `/api/agents/${agentId}/memory/stats`)
}

/** `GET .../builtin-tools` — `{agent_id, tools:[{name, enabled}]}`. */
export interface BuiltinTool {
  name: string
  enabled?: boolean
}

export async function fetchBuiltinTools(agentId: string): Promise<BuiltinTool[]> {
  const r = await req<{ tools: BuiltinTool[] }>('GET', `/api/agents/${agentId}/builtin-tools`)
  return r.tools ?? []
}

/**
 * `GET .../workspaces` — the agent's attached directories. Entries are
 * `serde_json::Value` on the server (verbatim passthrough), so every field
 * is optional here and the UI must render what exists, not a fixed schema.
 */
export interface WorkspaceEntry {
  id?: string
  /** The user's own label for this directory; absent until they set one. */
  alias?: string | null
  path?: string
  /** Not `read_only: bool` — the server serialises the mode as a string. */
  access?: 'read-only' | 'read-write'
  added_at?: string
  last_active?: string | null
  select_count?: number
}

export async function fetchWorkspaces(agentId: string): Promise<WorkspaceEntry[]> {
  const r = await req<{ workspaces: WorkspaceEntry[] }>('GET', `/api/agents/${agentId}/workspaces`)
  return r.workspaces ?? []
}

/** `PUT .../sessions/{sid}/workspace` — "Add to Chat" (§4.2). */
export async function attachWorkspace(agentId: string, sessionId: string, workspaceId: string): Promise<void> {
  await req<void>('PUT', `/api/agents/${agentId}/sessions/${sessionId}/workspace`, {
    workspace_id: workspaceId,
  })
}

/** `GET .../config` — the manifest/config view; keys are not a mobile contract. */
export async function fetchAgentConfig(agentId: string): Promise<Record<string, unknown>> {
  return req<Record<string, unknown>>('GET', `/api/agents/${agentId}/config`)
}

/* ------------------------------------------------------------------ */
/* PM: projects & tasks (§9) — proxied to acowork-pm under /api/pm     */
/* ------------------------------------------------------------------ */

/**
 * `X-Actor` is injected by the Gateway from the bearer token
 * (`pm_proxy.rs`), and a client-supplied one is DROPPED. So the mobile app
 * sends nothing but the token and cannot claim to be another principal.
 */

export type PmTaskStatus = 'pending' | 'in_progress' | 'submitted' | 'done' | 'rejected' | 'cancelled'

/** `GET /api/pm/projects` row. */
export interface PmProject {
  id: string
  title: string
  description?: string
  status: 'active' | 'archived' | 'completed'
  created_at: string
  updated_at: string
  /**
   * Free-form UI preferences (the icon reference lives here — see
   * `lib/projectIcon.ts`). The server always sends it; older servers may
   * not, so it stays optional.
   */
  metadata?: Record<string, unknown>
  members?: { instance_id: string }[]
}

/** `TaskResponse`: the flattened `Task` plus the derived board fields. */
export interface PmTask {
  id: string
  project_id: string
  /** Set for a workflow's task instead of a project's — and it is the container
   *  its rounds live in (a workflow group's chat is keyed by `w-…`). */
  workflow_id?: string | null
  title: string
  description?: string
  type: string
  status: PmTaskStatus
  review_status: 'not_required' | 'pending' | 'approved' | 'rejected'
  priority: 'low' | 'normal' | 'high' | 'urgent'
  assignee?: string | null
  /** RFC3339 wake-up time; the PM dispatch scanner pushes the task when due. */
  start_at?: string | null
  due_at?: string | null
  created_by: string
  created_at: string
  updated_at: string
  claimed_at?: string | null
  submitted_at?: string | null
  /** Design 27 §5.4.2: set once the scanner pushed the wake-up intent. */
  dispatched_at?: string | null
  /** Consecutive failed dispatch attempts (bounded backoff, then abandoned). */
  dispatch_attempts?: number
  /** Last dispatch failure reason; shown on the task surface (D3). */
  dispatch_error?: string | null
  result?: { text: string; attachment_ids?: string[] } | null
  is_blocked?: boolean
  blocked_by?: string[]
  depth: number
  parent_id?: string | null
}

/**
 * 服务端列表信封（`acowork_pm::api::page::ListPage`）—— 与 desktop
 * `pm-api.ts` 的 `PmListPage` 同一形状：条目在 `items`，`total` 是切页前的
 * 命中总数，`has_more` 说明还有没有下一页。
 */
export interface PmListPage<T> {
  items: T[]
  total: number
  offset: number
  limit: number
  returned: number
  has_more: boolean
}

/** 服务端单页上限（`api::page::MAX_LIST_PAGE`）。 */
const MAX_LIST_PAGE = 200

/**
 * 翻完所有页 —— 只给确实要**全集**的调用方（群面板的四列、live 测试）。
 * 会翻页的 UI 列表自己按 `limit`/`offset` 取一页，用 `has_more` 决定还能不能
 * 继续（`pmStore` 的任务流就是这么做的）。
 */
async function pmListAll<T>(path: string): Promise<T[]> {
  const sep = path.includes('?') ? '&' : '?'
  const all: T[] = []
  for (let offset = 0; ; ) {
    const page = await req<PmListPage<T>>(
      'GET',
      `${path}${sep}limit=${MAX_LIST_PAGE}&offset=${offset}`,
    )
    all.push(...page.items)
    if (!page.has_more || page.items.length === 0) return all
    offset += page.items.length
  }
}

export async function fetchProjects(): Promise<PmProject[]> {
  return pmListAll<PmProject>('/api/pm/projects')
}

/** One feed page: 30 rows, the usual mobile list budget. */
export const TASK_PAGE_SIZE = 30

/**
 * A project's WHOLE task list — the shape every caller before the feed used.
 *
 * Kept separate from [`fetchTaskPage`] on purpose: one function that answers
 * 30 rows or 500 depending on whether an options object was passed is a
 * silent-wrong-data trap (the group sheet builds its four columns from all of
 * them, and a default page there quietly drops tasks off the board).
 */
export async function fetchProjectTasks(projectId: string): Promise<PmTask[]> {
  return pmListAll<PmTask>(`/api/pm/projects/${projectId}/tasks`)
}

/**
 * One page of a project's tasks, as the service's list envelope.
 *
 * `has_more` (server-computed) is what the feed reads now — the old
 * "did this page come back full?" guess is gone, and so is the 500 KB answer.
 * `limit`/`offset` are server-side (`TaskFilter`), and the slice happens
 * BEFORE the per-task derived fields (`is_blocked` / reviewer) are computed.
 */
export async function fetchTaskPage(
  projectId: string,
  opts: { status?: PmTask['status']; offset?: number; limit?: number } = {},
): Promise<PmListPage<PmTask>> {
  const q = new URLSearchParams({
    limit: String(opts.limit ?? TASK_PAGE_SIZE),
    offset: String(opts.offset ?? 0),
  })
  if (opts.status) q.set('status', opts.status)
  return req<PmListPage<PmTask>>(
    'GET',
    `/api/pm/projects/${projectId}/tasks?${q.toString()}`,
  )
}

/** Per-project task tallies (`GET /api/pm/projects/counts`) — the status tabs
 *  read their numbers here: with a paged list the client no longer holds every
 *  row, so it cannot count them itself. */
export interface PmProjectCounts {
  project_id: string
  total: number
  submitted: number
  by_status: Record<string, number>
}

export async function fetchProjectCounts(): Promise<PmProjectCounts[]> {
  return req<PmProjectCounts[]>('GET', '/api/pm/projects/counts')
}

export async function fetchTask(taskId: string): Promise<PmTask> {
  return req<PmTask>('GET', `/api/pm/tasks/${taskId}`)
}

export async function fetchTaskChildren(taskId: string): Promise<PmTask[]> {
  return pmListAll<PmTask>(`/api/pm/tasks/${taskId}/children`)
}

/** 任务流转 (§2.1: the board is read-only, the transitions are not). */
export const pmClaimTask = (tid: string) => req<PmTask>('POST', `/api/pm/tasks/${tid}/claim`)
export const pmSubmitTask = (tid: string, text: string) =>
  req<PmTask>('POST', `/api/pm/tasks/${tid}/submit`, { text, attachment_ids: [] })
/** The human gate (`ReviewTaskRequest`): `approved` plus the optional
 *  `_comment` (rejection reason / approval note), which the service lands in the
 *  task's activity stream instead of dropping. */
export const pmReviewTask = (tid: string, approved: boolean, comment?: string) =>
  req<PmTask>('POST', `/api/pm/tasks/${tid}/review`, {
    approved,
    ...(comment ? { _comment: comment } : {}),
  })

/* ── Workflow runs (PM) ───────────────────────────────────────────────
 *
 * A workflow group's container id is the WORKFLOW id (`w-…`), so the group's
 * Workflows panel reads that workflow's runs — the same two endpoints Desktop's
 * `GroupWorkflowPanel` uses (`/workflows/{id}/runs`, `/runs/{rid}`), against the
 * same gateway prefix. Only the fields mobile renders are typed here: the node
 * tasks' title + status, and the definition snapshot the approval chip needs
 * to tell "submitted by an auto-approving node" from "waiting for a human".
 */

export type PmWorkflowRunStatus = 'scheduled' | 'running' | 'done' | 'failed' | 'cancelled' | 'skipped'

/** The slice of a definition node the run panel needs: its id (to match a run
 *  task back to its node) and whether that node auto-approves. */
export interface PmWorkflowRunNode {
  id: string
  /** `human` = the step waits for a person; `auto` = it stops at
   *  `submitted` because the engine accepted it. Absent on an older
   *  snapshot, where the panel treats the node as auto. */
  approval?: 'auto' | 'human'
}

export interface PmWorkflowRun {
  id: string
  workflow_id: string
  status: PmWorkflowRunStatus
  started_at?: string | null
  finished_at?: string | null
  definition_snapshot?: { nodes?: PmWorkflowRunNode[] } | null
}

/** One node task of a run — what the panel lists, one row each. */
export interface PmWorkflowRunTask {
  node_id: string
  task_id: string
  title: string
  status: PmTask['status']
  assignee?: string | null
  start_at?: string | null
}

export interface PmWorkflowRunDetail extends PmWorkflowRun {
  tasks: PmWorkflowRunTask[]
}

/** `GET /api/pm/workflows/{wid}/runs` — newest rounds first. */
export async function fetchWorkflowRuns(workflowId: string): Promise<PmWorkflowRun[]> {
  return req<PmWorkflowRun[]>('GET', `/api/pm/workflows/${encodeURIComponent(workflowId)}/runs`)
}

/** `GET /api/pm/workflows/{wid}/runs/{rid}` — one round with its node tasks. */
export async function fetchWorkflowRun(workflowId: string, runId: string): Promise<PmWorkflowRunDetail> {
  return req<PmWorkflowRunDetail>(
    'GET',
    `/api/pm/workflows/${encodeURIComponent(workflowId)}/runs/${encodeURIComponent(runId)}`,
  )
}

/* ------------------------------------------------------------------ */
/* Doc library (acowork-doc, §10)                                      */
/* ------------------------------------------------------------------ */
//
// The Gateway reverse-proxies `/api/doc/*` onto the doc service and STRIPS
// the `/api/doc` prefix, and the service mounts its routes with no `/api`
// base of their own — so the mobile path is `/api/doc/tree`, not
// `/api/doc/api/tree`. (Desktop agrees: `src/lib/doc-api.ts` fetches
// `${gw}/api/doc${path}` with `path` starting at `/docs`.) A doubled `api`
// returns 404 with an empty body, which is easy to mistake for "doc service
// is down".

/** One level of the tree: the service returns children only, never a
 *  recursive tree, so a directory is a screen rather than an expander. */
export interface DocTreeNode {
  dir_id: string
  name: string
  path: string
  files: DocMeta[]
  dirs: DirMeta[]
}

export interface DocMeta {
  doc_id: string
  name: string
  version: number
  created_at: string
  updated_at: string
  deleted: boolean
  import?: { instance_id: string; workspace_path: string } | null
}

export interface DirMeta {
  dir_id: string
  name: string
  updated_at: string
  deleted: boolean
  /** Library icon key (see `lib/libraryIcons.ts`). Only a top-level entry —
   *  a *library* — carries one; the service treats it as an opaque string, so
   *  an unknown key must fall back, never throw. */
  icon?: string | null
  /** Library description (display cache, same scope as `icon`). */
  description?: string | null
  /** Platform role of this node (`user_docs` / `project_docs` / `workflow_docs`
   *  / `user_favorites` / `user_home`), absent for a plain library. The tree
   *  segment of a platform dir is an ASCII constant or an id, so the role is
   *  what the display layer turns into a name — see `lib/docLabels.ts`. */
  kind?: string | null
  /** Display label when it differs from `name` (a project dir is named by its
   *  `project_id`; PM writes the title here when it pushes the dir). */
  display_name?: string | null
}

export interface DocContent {
  meta: DocMeta
  content: string
  path: string
}

export type DocRequestStatus = 'pending' | 'approved' | 'rejected' | 'expired'

export interface DocUpdateRequest {
  request_id: string
  doc_id: string
  path: string
  base_version: number
  content: string
  submitted_by: string
  status: DocRequestStatus
  created_at: string
  reviewed_at?: string | null
  review_note?: string | null
}

export interface DocSearchHit {
  doc_id: string
  name: string
  path: string
  snippet: string
  score: number
}

const DOC = '/api/doc'

export const fetchDocTree = (dirId?: string): Promise<DocTreeNode> =>
  req<DocTreeNode>('GET', dirId ? `${DOC}/tree?dir_id=${encodeURIComponent(dirId)}` : `${DOC}/tree`)

export const fetchDoc = (docId: string): Promise<DocContent> =>
  req<DocContent>('GET', `${DOC}/docs/${encodeURIComponent(docId)}`)

export const fetchDocRequests = (status?: DocRequestStatus): Promise<DocUpdateRequest[]> =>
  req<DocUpdateRequest[]>('GET', status ? `${DOC}/requests?status=${status}` : `${DOC}/requests`)

export const fetchDocRequest = (id: string): Promise<DocUpdateRequest> =>
  req<DocUpdateRequest>('GET', `${DOC}/requests/${encodeURIComponent(id)}`)

/**
 * Approving merges the submitted content into the document, so the reviewer
 * is part of the body and must be the human's own id. An agent submitting a
 * change cannot be the one accepting it — which is the entire reason this
 * queue exists instead of letting the agent write the doc directly.
 */
/**
 * Approve and reject do NOT share an envelope: approve answers
 * `ApproveDto { request, doc_version }` — the caller needs the version the
 * merge produced — while reject answers the bare request. Unwrapping is done
 * by the store, which only ever wants the request.
 */
export interface DocApproveResult {
  request: DocUpdateRequest
  doc_version: number
}

export const approveDocRequest = (id: string, reviewedBy: string): Promise<DocApproveResult> =>
  req<DocApproveResult>('POST', `${DOC}/requests/${encodeURIComponent(id)}/approve`, {
    reviewed_by: reviewedBy,
  })

export const rejectDocRequest = (id: string, reviewedBy: string): Promise<DocUpdateRequest> =>
  req<DocUpdateRequest>('POST', `${DOC}/requests/${encodeURIComponent(id)}/reject`, {
    reviewed_by: reviewedBy,
  })

export const searchDocs = (keyword: string, limit = 20): Promise<DocSearchHit[]> =>
  req<DocSearchHit[]>('GET', `${DOC}/search?keyword=${encodeURIComponent(keyword)}&limit=${limit}`)
