/**
 * A 1:1 thread with another human (design §2.3, ADR-076 §决策 8).
 *
 * Same visual grammar as the agent thread — turn grouping, avatar + name
 * header, bubbles, composer, edge-swipe back — but a much shorter list of
 * concerns: there is no session to switch, no `can_write` gate, no live
 * status, no approval card, and no tool/explore blocks. A human chat is a
 * flat log, so a "turn" here is just consecutive messages from the same
 * sender; the avatar and name render ONCE per turn and the bubbles stack
 * tightly beneath it (desktop cohesion).
 *
 * Freshness is push-first: the background channel subscribes
 * `acowork/users/{me}/chat/changed` and every signal re-reads this thread under
 * the store's `planPage` rule (design doc 25 §8). A 5 s poll only runs while that
 * subscribe is unavailable, plus an immediate refresh when the app returns to the
 * foreground (§11.3). Either way, a refresh never moves the viewport: see
 * `lib/stickToBottom.ts`.
 */

import { t as tr } from '../../i18n'
import { Fragment, useCallback, useEffect, useState, type ReactNode } from 'react'
import { BookOpen } from 'lucide-react'
import { NavBar } from '../../components/NavBar'
import { Composer } from '../../components/Composer'
import { ComposerPlus, ComposerUploadChips } from '../../components/ComposerPlus'
import { composerButtonState } from '../../lib/composerButton'
import { GroupDocsSheet } from '../../components/GroupPanelSheets'
import { useComposerUploads } from '../../lib/useComposerUploads'
import { uploadUserChatAttachment, userChatId } from '../../lib/api'
import { useNavStore } from '../../stores/navStore'
import { useUserChatStore, setUserChatThreadOnScreen } from '../../stores/userChatStore'
import { useAuthStore } from '../../stores/authStore'
import { useAgentStore } from '../../stores/agentStore'
import { Bubble, toMs } from '../../components/Bubble'
import { MessageAttachments } from '../../components/MessageAttachments'
import { AttachmentViewer } from '../../components/AttachmentViewer'
import { userChatSource, type ChatAttachment } from '../../lib/chatAttachment'
import { AuthImage } from '../../components/AuthImage'
import { BUILTIN_ICONS, BUILTIN_ICON_IDS } from '../../lib/builtinIcons'
import { daySeparator, timeGapSeparator } from '../../lib/time'
import { useStickToBottom } from '../../lib/stickToBottom'
import { Banner, ListRow } from '../../components/ui'
import { EdgeSwipe } from '../../components/EdgeSwipe'
import type { ChatMessage } from '../../lib/types'

/** Deterministic builtin icon picker (same algorithm as ChatListScreen). */
function pickIconId(seed: string): string | null {
  if (BUILTIN_ICON_IDS.length === 0 || !seed) return null
  let h = 0
  for (let i = 0; i < seed.length; i++) h = (seed.charCodeAt(i) + (h << 5) - h) | 0
  return BUILTIN_ICON_IDS[Math.abs(h) % BUILTIN_ICON_IDS.length] ?? null
}

export function UserChatScreen() {
  const peer = useUserChatStore((s) => s.activePeerId)
  const peerName = useUserChatStore((s) => s.activePeerName)
  const raw = useUserChatStore((s) => s.messages)
  const loading = useUserChatStore((s) => s.loading)
  const sending = useUserChatStore((s) => s.sending)
  const error = useUserChatStore((s) => s.error)
  const send = useUserChatStore((s) => s.send)
  const unseen = useUserChatStore((s) => s.unseenCount)
  const markSeen = useUserChatStore((s) => s.markSeen)
  const pop = useNavStore((s) => s.pop)
  const me = useAuthStore((s) => s.me)
  const baseUrl = useAuthStore((s) => s.baseUrl)
  const peerUser = useAgentStore((s) => (peer ? s.users.find((u) => u.id === peer) : undefined))

  const [draft, setDraft] = useState('')
  /** The library sheet behind the navbar action — a 1:1 has no roster and no
   *  tasks, so it is the only panel this surface has (design 27 §4.4). */
  const [docsOpen, setDocsOpen] = useState(false)
  /** The attachment whose bytes are being shown (`null` = closed). Same viewer
   *  the group surface uses; only the route the bytes come from differs. */
  const [viewing, setViewing] = useState<ChatAttachment | null>(null)

  // A human message and an agent message render through the same bubble, so
  // the wire shape is lifted to the shared one here, not in the store.
  const messages: ChatMessage[] = raw.map((m, i) => ({
    id: `${m.ts}-${i}`,
    role: m.from === me?.user_id ? 'user' : 'assistant',
    content: m.body,
    created_at: toMs(m.ts),
    kind: 'text',
    attachments: (m.attachments ?? []).map((a) => ({
      id: a.id,
      name: a.filename,
      mime: a.mime,
      size: a.size,
    })),
  }))

  // Follow rule: an arriving message must not hijack the viewport — it only
  // scrolls while the user is at the bottom. Switching peer re-pins; so does
  // sending (`stickNow`). Arriving while pinned means the reader is looking at
  // the spot it landed, so the badge is cleared on that render; arriving while
  // unpinned leaves it for the pill, and `onBecamePinned` clears it the moment
  // they scroll down to meet their messages (a scroll is not a render, so the
  // controller has to report it).
  const { ref: scrollRef, stickNow, isPinned } = useStickToBottom(
    [messages.length],
    peer,
    undefined,
    () => void markSeen(),
  )

  useEffect(() => {
    setUserChatThreadOnScreen(true)
    return () => setUserChatThreadOnScreen(false)
  }, [])

  useEffect(() => {
    if (unseen > 0 && isPinned()) void markSeen()
  }, [unseen, messages.length, isPinned, markSeen])

  const uploadOne = useCallback(
    (file: File, onProgress: (sent: number) => void, signal: AbortSignal) =>
      me && peer
        ? uploadUserChatAttachment(me.user_id, userChatId(me.user_id, peer), file, onProgress, signal)
        : Promise.reject(new Error('no peer')),
    [me, peer],
  )
  const { uploads, addFiles, remove: removeUpload, readyIds, clear: clearUploads } =
    useComposerUploads(uploadOne)

  /** The thread's attachment bytes live in the users service, not in a chat
   *  session's `files/` dir — a different route, the same viewer. */
  const attachmentSource =
    me && peer ? userChatSource(me.user_id, userChatId(me.user_id, peer)) : null

  const canSend = !!draft.trim() || readyIds().length > 0

  const submit = async () => {
    const text = draft.trim()
    const attachmentIds = readyIds()
    if (!canSend || sending) return
    stickNow()
    if (await send(text, attachmentIds.length > 0 ? attachmentIds : undefined)) {
      setDraft('')
      clearUploads()
    }
  }

  // Avatars mirror ChatDetailScreen: custom file → declared builtin →
  // deterministic builtin → initial. There is no per-user avatar-file route
  // for a peer, so the AuthImage fetch falls back to the builtin on failure.
  const myName = me?.display_name || me?.username || tr('我')
  const meAvatar: ReactNode = (() => {
    if (!me) return <span>{'?'}</span>
    const picked = pickIconId(myName)
    const fallbackSrc = me.builtin_avatar && BUILTIN_ICONS[me.builtin_avatar]
      ? BUILTIN_ICONS[me.builtin_avatar]
      : BUILTIN_ICONS[picked ?? '']
    const fallbackEl = fallbackSrc ? <img src={fallbackSrc} alt="" /> : <span>{myName.charAt(0)}</span>
    if (me.avatar) {
      const url = `${baseUrl}/api/users/${encodeURIComponent(me.user_id)}/avatar-file?path=${encodeURIComponent(me.avatar)}`
      return <AuthImage src={url} fallback={fallbackEl} />
    }
    return fallbackEl
  })()
  const peerDisplayName = peerUser?.display_name || peerName || peer || ''
  const peerAvatar: ReactNode = (() => {
    const picked = pickIconId(peerDisplayName)
    const fallbackSrc = peerUser?.builtin_avatar && BUILTIN_ICONS[peerUser.builtin_avatar]
      ? BUILTIN_ICONS[peerUser.builtin_avatar]
      : BUILTIN_ICONS[picked ?? '']
    const fallbackEl = fallbackSrc
      ? <img src={fallbackSrc} alt="" />
      : <span>{(peerDisplayName || '?').charAt(0)}</span>
    if (peerUser?.avatar && peer) {
      const url = `${baseUrl}/api/users/${encodeURIComponent(peer)}/avatar-file?path=${encodeURIComponent(peerUser.avatar)}`
      return <AuthImage src={url} fallback={fallbackEl} />
    }
    return fallbackEl
  })()

  if (!peer) {
    // Deep-linked or the store was cleared (logout): say so, never spin.
    return (
      <EdgeSwipe onBack={() => pop()}>
        <div className="screen">
          <NavBar onBack={() => pop()} title={tr('联系人')} />
          <div className="empty-state">{tr('该联系人会话已关闭，请返回重试')}</div>
        </div>
      </EdgeSwipe>
    )
  }

  return (
    <EdgeSwipe onBack={() => pop()}>
      <div className="screen">
        <NavBar
          onBack={() => pop()}
          title={peerName ?? peer}
          action={{
            icon: <BookOpen size={22} aria-hidden />,
            label: tr('文档库'),
            onClick: () => setDocsOpen(true),
          }}
        />

        {!me ? (
          <Banner tone="error">
            <ListRow label={tr('无法确定当前账号')} hint={tr('退出登录后重新登录即可恢复')} />
          </Banner>
        ) : null}
        {error ? <Banner tone="warning">{error}</Banner> : null}

        <div className="scroll scroll-chat" ref={scrollRef}>
          {loading ? <div className="empty-state">{tr('载入中…')}</div> : null}
          {!loading && messages.length === 0 ? <div className="empty-state">{tr('还没有消息')}</div> : null}
          {messages.length
            ? (() => {
                // Fold consecutive same-sender messages into one turn (the
                // agent thread's cohesion model): the avatar + name render
                // once, the bubbles stack tightly. A sender change, day
                // change or >5-min gap breaks a turn.
                type Turn = { isUser: boolean; items: ChatMessage[]; firstTs: number; prevTs: number | null }
                const turns: Turn[] = []
                messages.forEach((m, i) => {
                  const isUser = m.role === 'user'
                  const prev = i > 0 ? messages[i - 1]! : null
                  const prevTs = prev ? prev.created_at : null
                  const breakHere = !prev
                    || prev.role !== m.role
                    || !!daySeparator(prevTs, m.created_at)
                    || !!timeGapSeparator(prevTs, m.created_at)
                  if (!breakHere) {
                    turns[turns.length - 1]!.items.push(m)
                  } else {
                    turns.push({ isUser, items: [m], firstTs: m.created_at, prevTs })
                  }
                })
                return turns.map((turn) => {
                  const sep = daySeparator(turn.prevTs, turn.firstTs) ?? timeGapSeparator(turn.prevTs, turn.firstTs)
                  const avatar = turn.isUser ? meAvatar : peerAvatar
                  const name = turn.isUser ? myName : peerDisplayName
                  const role = turn.isUser
                    ? (me?.role === 'admin' ? tr('管理员') : me?.role === 'user' ? tr('用户') : null)
                    : (peerUser?.role === 'admin' ? tr('管理员') : peerUser?.role === 'user' ? tr('用户') : null)
                  return (
                    <Fragment key={turn.items[0]!.id}>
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
                          {turn.items.map((m) => (
                            <Fragment key={m.id}>
                              <MessageAttachments
                                attachments={(m.attachments ?? []).map((a) => ({
                                  id: a.id,
                                  filename: a.name,
                                  mime: a.mime,
                                  size: a.size,
                                }))}
                                source={attachmentSource}
                                onOpen={setViewing}
                                side={m.role === 'user' ? 'own' : 'peer'}
                              />
                              <Bubble msg={m} literal />
                            </Fragment>
                          ))}
                        </div>
                      </div>
                    </Fragment>
                  )
                })
              })()
            : null}
          {/* Unread arrivals while the reader was scrolled up: counted, never
              scrolled to. Tapping is the explicit act that re-claims the
              follow — the same convention as the peer IM apps. */}
          {unseen > 0 ? (
            <button
              type="button"
              className="chat-newpill"
              onClick={() => {
                stickNow()
                void markSeen()
              }}
            >
              {tr('{{n}} 条新消息', { n: unseen })}
            </button>
          ) : null}
        </div>

        <ComposerUploadChips items={uploads} onRemove={removeUpload} />

        <Composer
          value={draft}
          placeholder={tr('发送消息')}
          onChange={setDraft}
          leading={
            <ComposerPlus
              label={tr('添加')}
              disabled={!me || !peer}
              onPick={(files) => addFiles(files)}
            />
          }
          button={composerButtonState(
            {
              // A person-to-person thread has no turn to stop: this circle is
              // only ever Send.
              live: false,
              hasDraft: draft.trim().length > 0 || readyIds().length > 0,
              blocked: sending || !me || uploads.some((u) => u.status === 'uploading'),
            },
            { send: () => void submit(), stop: () => {} },
            { stop: tr('停止'), send: tr('发送'), sendNow: tr('发送并打断当前回答') },
          )}
        />

        {docsOpen ? <GroupDocsSheet onClose={() => setDocsOpen(false)} /> : null}
        {attachmentSource && viewing ? (
          <AttachmentViewer
            source={attachmentSource}
            attachment={viewing}
            onClose={() => setViewing(null)}
          />
        ) : null}
      </div>
    </EdgeSwipe>
  )
}
