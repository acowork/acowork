/**
 * Chat tab root: the unified IM conversation stream.
 *
 * Desktop splits this into an AgentList and a UserList side by side. On a
 * 390pt-wide screen there is no room for two lists, and IM users expect
 * ONE inbox. So agents, groups and contacts become `ListSection` groups
 * inside a single scroll view — same data, one column, native grouping.
 *
 * Section order mirrors the Desktop sidebar: the node-grouped agent list
 * first, then the project-group banner (which on Desktop sits below the
 * agents), then the contacts.
 *
 * Ordering is recency, active conversations first. A contact with no thread
 * yet is still listed (starting one is the point of the directory), sorted
 * below everyone who has messages.
 *
 * Two badges with two different truths (§8.5): a human thread has a
 * server-side read cursor, so its count is a NUMBER. An agent session has
 * none, so it gets no count at all — only a green dot while it is working,
 * which is the single status signal the Desktop sidebar shows too.
 *
 * One exception, and it is not a count either: an agent row gets a RED dot when
 * one of its sessions is holding a turn open for the reader (a tool approval,
 * an `ask_user_question`, or a turn paused at the iteration limit). Those cards
 * expire on their own and the Runtime then answers on the human's behalf, so a
 * parked agent that looks exactly like a busy one is how a decision gets made
 * for you. Same rule as Desktop's `lib/sessionAttention`, applied to the same
 * `.../sessions/+/state` fact — the two inboxes must not disagree.
 */

import { t as tr } from '../../i18n'
import { memo, useCallback, useEffect, useMemo, useState, type ReactNode } from 'react'
import { Monitor, Users } from 'lucide-react'
import { useAgentStore } from '../../stores/agentStore'
import { useChatStore } from '../../stores/chatStore'
import { useChatSessionStore } from '../../stores/chatSessionStore'
import { useProjectGroupStore } from '../../stores/projectGroupStore'
import { useUserChatStore } from '../../stores/userChatStore'
import { useNavStore } from '../../stores/navStore'
import { useAuthStore } from '../../stores/authStore'
import { formatListTime } from '../../lib/time'
import { ListSection, ListRow } from '../../components/ui'
import { ChatGroupIcon, ProjectGroupIcon, WorkflowGroupIcon } from '../../components/GroupKindIcons'
import { AuthImage } from '../../components/AuthImage'
import { BUILTIN_ICONS, BUILTIN_ICON_IDS } from '../../lib/builtinIcons'
import { agentAttention, agentIsWorking, attentionLabel } from '../../lib/sessionAttention'
import { splitGroupsByKind, type GroupBucket } from '../../lib/groupBuckets'
import type { ChatSessionInfo, NodeRow } from '../../lib/types'

/** Pick a stable builtin icon ID for a given seed (same as Desktop). */
function pickIconId(seed: string): string | null {
  if (BUILTIN_ICON_IDS.length === 0 || !seed) return null
  let h = 0
  for (let i = 0; i < seed.length; i++) h = (seed.charCodeAt(i) + (h << 5) - h) | 0
  return BUILTIN_ICON_IDS[Math.abs(h) % BUILTIN_ICON_IDS.length] ?? null
}

/** Render agent avatar: custom file → declared builtin → deterministic builtin. */
function AgentAvatar({ name, icon, avatar, agentId, baseUrl }: { name: string; icon?: string | null; avatar?: string | null; agentId: string; baseUrl: string }) {
  const picked = pickIconId(name)
  const fallbackSrc = (icon && BUILTIN_ICONS[icon]) ? BUILTIN_ICONS[icon] : BUILTIN_ICONS[picked ?? '']
  const fallbackEl = fallbackSrc
    ? <img src={fallbackSrc} alt="" />
    : <span>{name.charAt(0)}</span>

  if (avatar) {
    const url = `${baseUrl}/api/agents/${encodeURIComponent(agentId)}/avatar-file?path=${encodeURIComponent(avatar)}`
    return <AuthImage src={url} fallback={fallbackEl} />
  }
  return fallbackEl
}

/** Render user avatar: custom file → builtin icon → deterministic builtin. */
function UserAvatarEl({ name, avatar, builtinAvatar, baseUrl }: { name: string; avatar?: string | null; builtinAvatar?: string | null; baseUrl: string }) {
  const picked = pickIconId(name)
  const fallbackSrc = (builtinAvatar && BUILTIN_ICONS[builtinAvatar]) ? BUILTIN_ICONS[builtinAvatar] : BUILTIN_ICONS[picked ?? '']
  const fallbackEl = fallbackSrc
    ? <img src={fallbackSrc} alt="" />
    : <span>{name.charAt(0)}</span>

  if (avatar) {
    const url = `${baseUrl}/api/user/avatar-file?path=${encodeURIComponent(avatar)}`
    return <AuthImage src={url} fallback={fallbackEl} />
  }
  return fallbackEl
}

/** Group-header skeleton shared by every inbox section: leading glyph, then
 *  the name, then an optional trailing status dot. One shape for nodes and
 *  contacts so both read as the same kind of list entry. */
function GroupTitle({ icon, name, online }: { icon: ReactNode; name: string; online?: boolean }) {
  return (
    <span className="group-title">
      {icon}
      <span className="group-title-name">{name}</span>
      {online === undefined ? null : (
        <span
          className={`dot dot-sm ${online ? 'dot-online' : 'dot-offline'}`}
          aria-label={online ? tr('在线') : tr('离线')}
        />
      )}
    </span>
  )
}

/** Group header for one node: a computer glyph before the name — a node is a
 *  machine hosting agents, not a chat peer — and its online dot after the
 *  name. The dot follows the row rather than the status the inbox filtered
 *  on, so a node that drops offline between refreshes is never shown as up. */
function NodeTitle({ node }: { node: NodeRow }) {
  return (
    <GroupTitle
      icon={<Monitor className="group-title-icon" aria-hidden />}
      name={node.node_name ?? node.node_id}
      online={node.online}
    />
  )
}

/** Group header for the contacts section. A contact list has no aggregate
 *  presence (each peer is online or not on its own), so no status dot. */
function ContactsTitle() {
  return <GroupTitle icon={<Users className="group-title-icon" aria-hidden />} name={tr('联系人')} />
}

/** The three group sections (design 27 §4.4) — 自建群 / 项目群 / 工作流群.
 *  Desktop splits them the same way, with the same three glyphs, because one
 *  mixed "群聊" band made a project channel and a workflow's channel read
 *  alike until you opened the row. Like the contacts header: no aggregate
 *  state to advertise, so no dot. */
const GROUP_SECTION: Record<GroupBucket, { label: string; Icon: typeof ChatGroupIcon }> = {
  chat: { label: '自建群', Icon: ChatGroupIcon },
  project: { label: '项目群', Icon: ProjectGroupIcon },
  workflow: { label: '工作流群', Icon: WorkflowGroupIcon },
}

function GroupSectionTitle({ bucket }: { bucket: GroupBucket }) {
  const { label, Icon } = GROUP_SECTION[bucket]
  return <GroupTitle icon={<Icon className="group-title-icon" />} name={tr(label)} />
}

/** A group row's avatar: a deterministic builtin keyed by the title — the
 *  same rule an unnamed contact gets. There is no per-group icon on the
 *  wire, and inventing one client-side would put the truth in two places. */
function GroupAvatar({ title }: { title: string }) {
  const picked = pickIconId(title)
  const src = picked ? BUILTIN_ICONS[picked] : undefined
  return src ? <img src={src} alt="" /> : <span>{title.charAt(0) || tr('群')}</span>
}

/** One group row of one section. `unread` is the server's per-participant
 *  count (§4.6) — the ONE numeric badge a group row wears, exactly like the
 *  contact rows' cursor. */
function GroupRowView({ g, unread, onOpen }: { g: ChatSessionInfo; unread: number; onOpen: (id: string) => void }) {
  return (
    <ListRow
      avatar={<GroupAvatar title={g.title} />}
      onClick={() => onOpen(g.session_id)}
      label={<span className="row-title">{g.title}</span>}
      value={formatListTime(g.last_active_at * 1000)}
      hint={g.last_message_preview || tr('群聊')}
      badge={unread > 0 ? unread : undefined}
    />
  )
}

/** The three group sections, in Desktop's sidebar order (自建群 → 项目群 →
 *  工作流群). An empty bucket renders nothing: a "项目群" header over no rows
 *  claims the reader has project channels and hides them. */
function GroupSections({ rows, onOpen }: {
  rows: { g: ChatSessionInfo; unread: number }[]
  onOpen: (sessionId: string) => void
}) {
  const buckets = useMemo(() => splitGroupsByKind(rows.map((r) => r.g)), [rows])
  const unreadOf = useMemo(() => new Map(rows.map((r) => [r.g.session_id, r.unread])), [rows])
  return (
    <>
      {(Object.keys(GROUP_SECTION) as GroupBucket[]).map((bucket) =>
        buckets[bucket].length > 0 ? (
          <ListSection key={bucket} title={<GroupSectionTitle bucket={bucket} />}>
            {buckets[bucket].map((g) => (
              <GroupRowView key={g.session_id} g={g} unread={unreadOf.get(g.session_id) ?? 0} onOpen={onOpen} />
            ))}
          </ListSection>
        ) : null,
      )}
    </>
  )
}

/**
 * One mounted bot row, and the only thing that reads a row's own data.
 *
 * It subscribes to ITS agent's entry and ITS agent's session facts, so the two
 * pushes that change rows most often — the retained `.../inbox` snapshot and
 * the fleet-wide `.../sessions/+/state` fact — redraw exactly the one row that
 * changed. The list above it never subscribes to the fact map at all; it only
 * orders ids.
 *
 * Nothing here is "the session you are looking at", so there is nothing to
 * suppress: an agent parked on a card gets its dot whether or not it is the
 * last one you opened. An offline agent holds no obligation (`applyPresence`
 * drops its facts), so the presence check is belt-and-braces.
 */
const BotRow = memo(function BotRow({
  agentId,
  baseUrl,
  onOpen,
}: {
  agentId: string
  baseUrl: string
  onOpen: (id: string) => void
}) {
  const a = useAgentStore((s) => s.agentList.find((x) => x.id === agentId))
  const statuses = useAgentStore((s) => s.sessionStatuses[agentId])
  const starting = useAgentStore((s) => s.startingAgentIds.has(agentId))
  if (!a) return null
  const recent = a.recent ?? null
  // Presence from the directory's `alive`/`lifecycle`; working from the
  // presence socket's `.../sessions/+/state` pushes — the same signal
  // Desktop's `busyAgentIds` reads (the directory and the AgentStatus wire
  // never carry `busy`).
  const working = a.status !== 'offline' && agentIsWorking(statuses)
  const cls =
    a.status === 'offline'
      ? 'dot dot-offline'
      : a.status === 'error'
        ? 'dot dot-error'
        : working
          ? 'dot dot-busy'
          : 'dot dot-online'
  const dotText =
    a.status === 'offline' ? tr('离线') : a.status === 'error' ? tr('异常') : working ? tr('正在工作') : tr('在线')
  return (
    <ListRow
      avatar={<AgentAvatar name={a.name} icon={a.icon} avatar={a.avatar} agentId={a.id} baseUrl={baseUrl} />}
      onClick={() => onOpen(a.id)}
      attention={attentionLabel(a.status === 'offline' ? undefined : agentAttention(statuses))}
      label={
        <span className="row-title">
          {a.name}
          {starting ? (
            <span className="dot-spinner" aria-label={tr('正在启动')} title={tr('正在启动')} />
          ) : (
            <span className={`dot-sm ${cls}`} aria-label={dotText} title={dotText} />
          )}
        </span>
      }
      value={formatListTime(recent?.updated_at)}
      // Mobile used to show `last_message || title`, i.e. the latest message
      // preview under each agent. That diverged from the Desktop sidebar, which
      // shows the *session title* — and the message preview in this list is
      // largely noisy (long bodies get truncated, code blocks render as
      // mojibake). Unify on title for cross-platform consistency. Empty-title
      // sessions fall through to "暂无会话".
      hint={starting ? tr('正在启动…') : recent?.title || tr('暂无会话')}
    />
  )
})

export function ChatListScreen() {
  const agents = useAgentStore((s) => s.agentList)
  const users = useAgentStore((s) => s.users)
  const nodes = useAgentStore((s) => s.nodes)
  const refreshInbox = useAgentStore((s) => s.refreshInbox)
  const loading = useAgentStore((s) => s.directoryLoading)
  const push = useNavStore((s) => s.push)
  const baseUrl = useAuthStore((s) => s.baseUrl)

  const chats = useUserChatStore((s) => s.chats)
  const refreshChats = useUserChatStore((s) => s.refreshChats)

  const groups = useProjectGroupStore((s) => s.groups)
  const fetchGroups = useProjectGroupStore((s) => s.fetchGroups)
  const meId = useAuthStore((s) => s.me?.user_id ?? '')

  const [query, setQuery] = useState('')

  // Node groups start collapsed, like Desktop's AgentList (`expandedNodes`
  // starts empty there). A gateway with a hundred bots on twenty nodes is a
  // hundred rows and a hundred avatar reads; the inbox should cost a screen of
  // group headers until the user asks for one of them. A search turns every
  // group open — a result the user cannot see is not a result.
  const [expandedNodes, setExpandedNodes] = useState<Set<string>>(() => new Set())
  const toggleNode = (nodeId: string) =>
    setExpandedNodes((prev) => {
      const next = new Set(prev)
      if (next.has(nodeId)) next.delete(nodeId)
      else next.add(nodeId)
      return next
    })
  const searching = query.trim().length > 0

  // Entering the inbox re-pulls directory + sessions + previews (§8.5), and
  // the group list with them: the same IM truth the doorbell keeps warm, read
  // whole on entry so a badge left elsewhere is gone by the time you look.
  useEffect(() => {
    void refreshInbox()
    void refreshChats()
    void fetchGroups()
  }, [refreshInbox, refreshChats, fetchGroups])

  const q = query.trim().toLowerCase()
  const match = (name: string, sub?: string | null) =>
    !q || name.toLowerCase().includes(q) || (sub ?? '').toLowerCase().includes(q)

  // Visible-online nodes only. The server already dropped nodes this account
  // cannot view (ADR-087); `online` drops the offline ones. An agent whose
  // node is not in this map is hidden — no fallback bucket, because after the
  // backend's Node->Agent cascade fix a listed agent always has a viewable,
  // and here online, node.
  const onlineById = useMemo(
    () => new Map(nodes.filter((n) => n.online).map((n) => [n.node_id, n])),
    [nodes],
  )

  const agentRows = useMemo(() => {
    return agents
      // The row's title and timestamp come WITH the row: the directory read
      // asks for the Gateway's per-agent inbox snapshot (`?with_inbox=1`), and
      // the fleet-wide `.../inbox` push patches that one field. Reading them
      // off a per-agent session list is what used to cost one request per bot.
      .map((a) => ({ a, recent: a.recent ?? null }))
      .filter(({ a }) => match(a.name))
      .filter(({ a }) => onlineById.has(a.node_id))
      .sort((x, y) => (y.recent?.updated_at ?? 0) - (x.recent?.updated_at ?? 0))
  }, [agents, q, onlineById])

  // Bucket the (already recency-sorted) rows under their node, so within-group
  // order stays by recency; groups themselves sort by their newest member.
  const onlineGroups = useMemo(() => {
    const buckets = new Map<string, typeof agentRows>()
    for (const row of agentRows) {
      const arr = buckets.get(row.a.node_id)
      if (arr) arr.push(row)
      else buckets.set(row.a.node_id, [row])
    }
    const newest = (rows: typeof agentRows) => Math.max(0, ...rows.map((r) => r.recent?.updated_at ?? 0))
    return [...buckets.entries()]
      .map(([nodeId, rows]) => ({ node: onlineById.get(nodeId)!, rows }))
      .sort((x, y) => newest(y.rows) - newest(x.rows))
  }, [agentRows, onlineById])

  const chatByPeer = useMemo(() => new Map(chats.map((c) => [c.peer_user_id, c])), [chats])

  const userRows = useMemo(() => {
    return users
      .map((u) => ({ u, chat: chatByPeer.get(u.id) }))
      .filter(({ u, chat }) => match(u.display_name, chat?.last_message_preview))
      .sort((x, y) => (y.chat?.last_active_at ?? 0) - (x.chat?.last_active_at ?? 0))
  }, [users, chatByPeer, q])

  // The group section: the store's list is already recency-sorted; the inbox
  // only adds the search filter and reads this account's own unread count off
  // the server's per-participant map (§4.6) — the ONE numeric badge a group
  // row wears, exactly like the contact rows' server cursor.
  const groupRows = useMemo(() => {
    return groups
      .filter((g) => match(g.title, g.last_message_preview))
      .map((g) => ({ g, unread: meId ? g.unread?.[meId] ?? 0 : 0 }))
  }, [groups, meId, q])

  // Stable identity: `BotRow` is memoised on its props, and a handler rebuilt
  // every render would re-render every mounted row on every list change.
  const openAgent = useCallback(
    async (agentId: string) => {
      // Offline → wake it in place, do NOT open a chat against a stopped
      // Runtime (that was the blank screen). Re-tap once the row goes online.
      const info = useAgentStore.getState().agentList.find((a) => a.id === agentId)
      if (info?.status === 'offline') {
        void useAgentStore.getState().startAgent(agentId)
        return
      }
      useChatStore.getState().selectAgent(agentId)
      // Wave 5.5 (design 27 §6.1): the PRIMARY agent surface is the Chat
      // session. The execution-session list the tap used to land on is now
      // behind the status card and the navbar "历史" entry in AgentChatScreen.
      // `openAgent` is fire-and-forget: the screen gates on `resolved` and
      // shows its own error, so a slow default-session call never blocks the
      // navigation. `sessionId` (the inbox's last-tapped session hint) is
      // dropped deliberately — it addressed the old execution surface.
      void useChatSessionStore.getState().openAgent(agentId)
      push('chat/agent')
    },
    [push],
  )

  const openUser = (peerId: string, peerName: string) => {
    void useUserChatStore.getState().openChat(peerId, peerName)
    push('chat/user')
  }

  // The group tap: select the session, then open its transcript window
  // fire-and-forget — the screen gates on the window itself, the same rule
  // `openAgent` follows for the pair's default session.
  const openGroup = (sessionId: string) => {
    useProjectGroupStore.getState().selectGroup(sessionId)
    void useChatSessionStore.getState().openGroup(sessionId)
    push('chat/group')
  }

  return (
    <div className="screen">
      {/* The field IS the head of this list (`.navbar--search`): the TabBar
          already says which tab you are on, so a headline above the box that
          says 搜索… was 65dp spent on one word. */}
      <header className="navbar navbar--search">
        <input
          className="searchbar-input"
          type="search"
          inputMode="search"
          placeholder={tr('搜索群聊、Bot 或联系人')}
          aria-label={tr('搜索')}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
      </header>

      <div className="scroll scroll--tabbar">
        {loading && agents.length === 0 ? <div className="empty-state">{tr('载入中…')}</div> : null}
        {onlineGroups.map((g) => (
          <ListSection
            key={g.node.node_id}
            title={<NodeTitle node={g.node} />}
            open={searching || expandedNodes.has(g.node.node_id)}
            onToggle={() => toggleNode(g.node.node_id)}
          >
            {g.rows.map(({ a }) => (
              <BotRow key={a.id} agentId={a.id} baseUrl={baseUrl} onOpen={openAgent} />
            ))}
          </ListSection>
        ))}
        {onlineGroups.length === 0 && !loading ? (
          <ListSection>
            <ListRow label={tr('暂无 Bot')} hint={tr('在桌面端安装后出现在这里')} />
          </ListSection>
        ) : null}

        {groupRows.length > 0 ? (
          <GroupSections rows={groupRows} onOpen={openGroup} />
        ) : null}

        <ListSection title={<ContactsTitle />}>
          {userRows.map(({ u, chat }) => (
            <ListRow
              key={u.id}
              avatar={<UserAvatarEl name={u.display_name} avatar={u.avatar} builtinAvatar={u.builtin_avatar} baseUrl={baseUrl} />}
              onClick={() => openUser(u.id, u.display_name)}
              label={
                <span className="row-title">
                  {u.display_name}
                  {u.online ? <span className="dot dot-online" aria-label={tr('在线')} /> : null}
                </span>
              }
              value={formatListTime(chat ? chat.last_active_at * 1000 : undefined)}
              hint={chat?.last_message_preview || tr('开始对话')}
              badge={chat && chat.unread_count > 0 ? chat.unread_count : undefined}
            />
          ))}
          {users.length === 0 && !loading ? (
            <ListRow label={tr('暂无联系人')} hint={tr('在桌面端邀请成员后出现在这里')} />
          ) : null}
        </ListSection>
      </div>
    </div>
  )
}
