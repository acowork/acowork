// L3 case 2 — 执行 session 里 user 气泡显示发起方，而不是当前登录账号
// (matrix row 6).
//
// The initiator field being right on the wire does not mean the bubble is
// right: the execution surface used to paint the human side from
// `userProfileStore` (whoever is logged in NOW), so switching accounts
// repainted somebody else's session with the new account's name and avatar.
// Here the logged-in account is nicholas and the session's initiator is alice —
// the bubble must name alice.
import { ChatPanel } from "../../src/components/chat/ChatPanel";
import { ChatPaneScopeProvider } from "../../src/lib/chatPaneScope";
import { useAgentStore } from "../../src/stores/agentStore";
import { useAuthStore } from "../../src/stores/authStore";
import { useChatStore } from "../../src/stores/chatStore";
import { useUserProfileStore } from "../../src/stores/userProfileStore";
import { mount, stubGatewayOrigin } from "./mount";

export const ME_ID = "user-nicholas";
export const ME_NAME = "nicholas";
export const INITIATOR_ID = "user-alice";
export const INITIATOR_NAME = "Alice Chen";
export const AGENT = "com.acowork.senior-engineer";
export const SESSION = "exec-9";
export const USER_LINE = "登录页的按钮点不动，帮忙看看";
export const AGENT_LINE = "已定位到 onSubmit 被提前 return";

export async function run(): Promise<void> {
  stubGatewayOrigin();

  useAuthStore.setState({
    account: { user_id: ME_ID, username: ME_NAME, role: "admin" } as never,
    accessToken: "l3-token",
  });
  useUserProfileStore.setState({
    profile: {
      displayName: ME_NAME,
      backendAvatarUrl: null,
      backendBuiltinAvatarId: null,
    } as never,
  });
  useAgentStore.setState({
    agents: {
      [AGENT]: {
        meta: { name: "Builder", role: "engineer", alive: true, ready: true },
        sessions: [
          {
            session_id: SESSION,
            title: "登录页修复",
            created_at: "2026-01-01T00:00:00Z",
            can_write: true,
            is_active: true,
            initiator: INITIATOR_ID,
          },
        ],
        pagination: { currentPage: 1, totalPages: 1, totalCount: 1, pageSize: 20 },
        isLoading: false,
        sessionTitle: "登录页修复",
      },
    } as never,
  } as never);

  // Real open sequence: the panel's messages come from the same store path a
  // user's click takes, not from a hand-written cache.
  await useChatStore.getState().openSession(AGENT, SESSION);

  mount(
    <ChatPaneScopeProvider value={{ agentId: AGENT, sessionId: SESSION }}>
      <ChatPanel />
    </ChatPaneScopeProvider>,
  );
}
