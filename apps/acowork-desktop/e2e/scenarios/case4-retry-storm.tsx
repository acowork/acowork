// L3 case 4 — 模型超时后点 retry 不出现渲染风暴 (matrix row 19).
//
// The sentinel is the render-health probe (`lib/renderHealth.ts`): a storm is
// two consecutive 1 s windows above 30 commits/s. The probe is the app's own
// canary for "the frame budget was broken", so the case does not need to know
// WHICH path stormed — it watches the verdict the title-bar capsule watches.
//
// The root <React.Profiler> below is the same wiring `src/main.tsx` does
// (debug builds only); without it there is nothing to count.
import React from "react";
import { ChatPanel } from "../../src/components/chat/ChatPanel";
import { ChatPaneScopeProvider } from "../../src/lib/chatPaneScope";
import { getRenderHealth } from "../../src/lib/renderHealth";
import { enableRenderHealth, noteCommit } from "../../src/lib/renderRateProbe";
import { useAgentStore } from "../../src/stores/agentStore";
import { useAuthStore } from "../../src/stores/authStore";
import { useChatStore } from "../../src/stores/chatStore";
import i18n from "../../src/i18n";
import { mount, stubGatewayOrigin } from "./mount";

export const AGENT = "com.acowork.senior-engineer";
export const SESSION = "exec-4";
export const ERROR_LINE = "Model request timed out after 120s";

export async function run(): Promise<void> {
  stubGatewayOrigin();
  void i18n.changeLanguage("zh-CN");

  useAuthStore.setState({
    account: { user_id: "user-me", username: "me", role: "admin" } as never,
    accessToken: "l3-token",
  });
  useAgentStore.setState({
    selectedAgentId: AGENT,
    agents: {
      [AGENT]: {
        meta: { name: "Builder", role: "engineer", alive: true, ready: true },
        sessions: [
          {
            session_id: SESSION,
            title: "超时的一次执行",
            created_at: "2026-01-01T00:00:00Z",
            can_write: true,
            is_active: true,
          },
        ],
        pagination: { currentPage: 1, totalPages: 1, totalCount: 1, pageSize: 20 },
        isLoading: false,
        sessionTitle: "超时的一次执行",
      },
    } as never,
  } as never);

  await useChatStore.getState().openSession(AGENT, SESSION);

  // What the MQTT `error` event leaves behind (chatStore's error case): the
  // banner with the retry control, not a transcript row.
  useChatStore.setState((s) => {
    const agent = s.agentStates[AGENT]!;
    return {
      agentStates: {
        ...s.agentStates,
        [AGENT]: {
          ...agent,
          sessionStates: {
            ...agent.sessionStates,
            [SESSION]: {
              ...agent.sessionStates[SESSION]!,
              serverError: {
                content: ERROR_LINE,
                errorType: "ModelTimeout",
                timestamp: Date.now(),
              },
            },
          },
        },
      },
    };
  });

  // The probe is off by default (a user preference); this case turns it on
  // exactly the way the settings switch does.
  enableRenderHealth();
  // The snapshot is what the render-health capsule reads; the spec polls it
  // through this handle instead of reading the DOM of a component that is not
  // mounted here.
  (window as unknown as { __renderHealth: typeof getRenderHealth }).__renderHealth =
    getRenderHealth;

  mount(
    <React.Profiler id="root" onRender={noteCommit}>
      <ChatPaneScopeProvider value={{ agentId: AGENT, sessionId: SESSION }}>
        <ChatPanel />
      </ChatPaneScopeProvider>
    </React.Profiler>,
  );
}
