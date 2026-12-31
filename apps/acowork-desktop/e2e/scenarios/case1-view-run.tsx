// L3 case 1 — 群聊点「查看执行」一直 loading 进不去 (matrix row 7).
//
// Three things had to line up for this to work and all three were timing
// facts a jsdom test cannot see:
//   1. a read-only / idle session tab is pruned by `is_active`, so the tab the
//      user just opened vanished under them;
//   2. `setMode` is a silent no-op while the Chat session is unresolved;
//   3. `resolveActiveSession` steals the active session back.
// The observable symptom was a tab that never painted a transcript.
//
// The assertion is the positive one: after one click the exec tab shows the
// session's own messages. A stuck spinner fails it.
import { GroupChatPanel } from "../../src/components/chat/GroupChatPanel";
import { useAgentStore } from "../../src/stores/agentStore";
import { useAuthStore } from "../../src/stores/authStore";
import { useChatSessionStore, type ChatMessageRow } from "../../src/stores/chatSessionStore";
import { useProjectGroupStore } from "../../src/stores/projectGroupStore";
import { useUserProfileStore } from "../../src/stores/userProfileStore";
import { mount, stubGatewayOrigin, windowOf } from "./mount";

export const ME = "user-me";
export const AGENT = "com.acowork.senior-engineer";
export const GROUP = "group-1";
/** The execution session the run bubble names. */
export const EXEC_SESSION = "exec-7";
/** The body the exec transcript answers with — the spec looks for it. */
export const EXEC_ANSWER = "构建挂了是因为 lockfile 里钉的是旧版本";

function rows(): ChatMessageRow[] {
  return [
    {
      seq: 1,
      ts: 1,
      from: ME,
      kind: "user_message",
      body: "帮我看看构建",
      to: AGENT,
      meta: { message_id: "u1" },
    },
    // The round pointer (D3): bodyless, and it names a run.
    {
      seq: 2,
      ts: 2,
      from: AGENT,
      kind: "execution_round",
      body: "",
      to: ME,
      meta: {
        message_id: `round:${EXEC_SESSION}|r2`,
        agent_instance_id: AGENT,
        agent_session_id: EXEC_SESSION,
        round_id: "r2",
        in_reply_to: "u1",
      },
    },
  ];
}

export function run(): void {
  stubGatewayOrigin();

  useAuthStore.setState({
    account: { user_id: ME, username: "me", role: "admin" } as never,
    accessToken: "l3-token",
  });
  useUserProfileStore.setState({
    profile: { displayName: "You" } as never,
  });
  useProjectGroupStore.setState({
    activeGroupId: GROUP,
    groups: [
      {
        session_id: GROUP,
        title: "交付群",
        kind: "user_group",
        participants: [
          { id: ME, identity: "human" },
          { id: AGENT, identity: "agent" },
        ],
        unread: {},
      },
    ] as never,
    dms: [],
  } as never);
  useAgentStore.setState({
    agents: {
      [AGENT]: {
        // `alive` is the ChatPanel's gate: a stopped bot paints the start
        // button instead of a transcript.
        meta: { name: "Builder", role: "engineer", alive: true, ready: true },
        // `can_write: false` on purpose: this is the session the pruning bug
        // used to drop.
        sessions: [
          {
            session_id: EXEC_SESSION,
            title: "Fix the build",
            created_at: "2026-01-01T00:00:00Z",
            can_write: false,
            is_active: false,
          },
        ],
        pagination: { currentPage: 1, totalPages: 1, totalCount: 1, pageSize: 20 },
        isLoading: false,
        sessionTitle: "Fix the build",
      },
    } as never,
  } as never);
  useChatSessionStore.setState({
    windows: { [GROUP]: windowOf(rows()) },
    sending: { [GROUP]: false },
    inflight: {},
    groupTabs: {},
  } as never);

  mount(<GroupChatPanel />);
}
