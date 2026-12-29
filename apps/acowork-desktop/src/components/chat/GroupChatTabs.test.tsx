// @vitest-environment jsdom
/**
 * The group chat's tab strip (ADR-135 D12 U2, revised 2026-12-29).
 *
 * A group chat opens its members' execution sessions as TABS IN ITS OWN STRIP
 * instead of jumping to the bot's page. Three things have to hold, and each
 * one has broken before somewhere in this codebase:
 *
 *  1. the strip shows the pinned group conversation + one closable tab per
 *     member session, labelled with the bot's name (a group mixes members);
 *  2. the group's tab list is its own — `(agentId, sessionId)` pairs, not a
 *     bot's `openSessionIds`;
 *  3. a pane scope pins the pair the tab names, and falls back to the global
 *     selection when there is none (the 1:1 page's path, unchanged).
 */
import { fireEvent, render } from "@testing-library/react";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { GroupChatTabBar } from "./GroupChatTabBar";
import { useAgentStore } from "../../stores/agentStore";
import { useChatStore } from "../../stores/chatStore";
import { useChatSessionStore } from "../../stores/chatSessionStore";
import {
  ChatPaneScopeProvider,
  currentPaneAgentId,
  usePaneAgentId,
  usePaneSessionId,
} from "../../lib/chatPaneScope";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("../common/Tooltip", () => ({
  Tooltip: ({ children }: { children?: React.ReactNode }) => <>{children}</>,
}));

const BOT_A = "agent-a";
const BOT_B = "agent-b";
const SESSION_1 = "sess-1";
const SESSION_2 = "sess-2";

function seedStores() {
  useAgentStore.setState({
    agents: {
      [BOT_A]: {
        meta: { name: "Alpha" },
        sessions: [{ session_id: SESSION_1, title: "把构建修好" }],
      } as never,
      [BOT_B]: {
        meta: { name: "Beta" },
        sessions: [{ session_id: SESSION_2, title: "Untitled" }],
      } as never,
    },
  });
  useChatStore.setState({
    agentStates: {
      [BOT_A]: {
        openSessionIds: [SESSION_1],
        activeSessionId: SESSION_1,
        sessionStates: { [SESSION_1]: { title: "把构建修好" } },
      },
      [BOT_B]: {
        openSessionIds: [SESSION_2],
        activeSessionId: SESSION_2,
        sessionStates: { [SESSION_2]: { title: "Untitled" } },
      },
    } as never,
  });
}

describe("GroupChatTabBar", () => {
  it("paints the pinned group tab plus a member tab labelled with its bot", () => {
    seedStores();
    const { container } = render(
      <GroupChatTabBar
        groupLabel="groupChat.tabLabel"
        tabs={[{ agentId: BOT_A, sessionId: SESSION_1 }]}
        active={null}
        onSelectGroup={() => {}}
        onSelect={() => {}}
        onClose={() => {}}
      />,
    );
    expect(container.querySelector('[data-group-tab="pinned"]')?.textContent).toContain(
      "groupChat.tabLabel",
    );
    const tab = container.querySelector(`[data-group-session-id="${SESSION_1}"]`);
    expect(tab, "the member tab must be in the strip").not.toBeNull();
    // A group mixes members: "Untitled" alone would be three identical tabs.
    expect(tab!.textContent).toContain("Alpha");
    expect(tab!.textContent).toContain("把构建修好");
  });

  it("selects and closes by the (agent, session) pair", () => {
    seedStores();
    const onSelect = vi.fn();
    const onClose = vi.fn();
    const tab = { agentId: BOT_A, sessionId: SESSION_1 };
    const { container } = render(
      <GroupChatTabBar
        groupLabel="groupChat.tabLabel"
        tabs={[tab]}
        active={null}
        onSelectGroup={() => {}}
        onSelect={onSelect}
        onClose={onClose}
      />,
    );
    fireEvent.click(container.querySelector(`[data-group-session-id="${SESSION_1}"]`)!);
    expect(onSelect).toHaveBeenCalledWith(tab);
    const closeBtn = container.querySelector(
      `[data-group-session-id="${SESSION_1}"] button`,
    ) as HTMLElement;
    fireEvent.click(closeBtn);
    expect(onClose).toHaveBeenCalledWith(tab);
    // The close button must not also front the tab it is closing.
    expect(onSelect).toHaveBeenCalledTimes(1);
  });

  it("keeps the strip's grammar: the chat strip's own band", () => {
    seedStores();
    const { container } = render(
      <GroupChatTabBar
        groupLabel="groupChat.tabLabel"
        tabs={[]}
        active={null}
        onSelectGroup={() => {}}
        onSelect={() => {}}
        onClose={() => {}}
      />,
    );
    const strip = container.firstElementChild!;
    expect(strip.className).toContain("pt-[5px]");
    expect(strip.className).toContain("border-b border-border-divider");
  });
});

describe("group tab state", () => {
  it("opens, fronts and closes member tabs per group", () => {
    const store = useChatSessionStore.getState();
    store.openGroupExecTab("g1", { agentId: BOT_A, sessionId: SESSION_1 });
    store.openGroupExecTab("g1", { agentId: BOT_B, sessionId: SESSION_2 });
    // Re-opening an open pair fronts it instead of duplicating the tab.
    store.openGroupExecTab("g1", { agentId: BOT_A, sessionId: SESSION_1 });
    let pane = useChatSessionStore.getState().groupTabs.g1;
    expect(pane.tabs).toHaveLength(2);
    expect(pane.active).toEqual({ agentId: BOT_A, sessionId: SESSION_1 });

    useChatSessionStore.getState().setGroupActiveTab("g1", null);
    expect(useChatSessionStore.getState().groupTabs.g1.active).toBeNull();

    useChatSessionStore
      .getState()
      .closeGroupExecTab("g1", { agentId: BOT_A, sessionId: SESSION_1 });
    pane = useChatSessionStore.getState().groupTabs.g1;
    expect(pane.tabs).toEqual([{ agentId: BOT_B, sessionId: SESSION_2 }]);

    useChatSessionStore
      .getState()
      .closeGroupExecTab("g1", { agentId: BOT_B, sessionId: SESSION_2 });
    // Last tab closed → back to the pinned group conversation, never a blank pane.
    expect(useChatSessionStore.getState().groupTabs.g1).toEqual({ tabs: [], active: null });
  });

  it("keeps one group's tabs out of another's and out of the bot's own strip", () => {
    seedStores();
    const store = useChatSessionStore.getState();
    store.openGroupExecTab("g2", { agentId: BOT_A, sessionId: SESSION_1 });
    expect(useChatSessionStore.getState().groupTabs.g1?.tabs ?? []).not.toContainEqual({
      agentId: BOT_A,
      sessionId: SESSION_1,
    });
    expect(useChatStore.getState().agentStates[BOT_A].openSessionIds).toEqual([SESSION_1]);
  });
});

describe("chat pane scope", () => {
  function Probe() {
    return (
      <span data-testid="probe">{`${usePaneAgentId() ?? "-"}|${usePaneSessionId() ?? "-"}`}</span>
    );
  }

  it("reads the scope's pair when there is one", () => {
    useAgentStore.setState({ selectedAgentId: BOT_B });
    seedStores();
    const { getByTestId } = render(
      <ChatPaneScopeProvider value={{ agentId: BOT_A, sessionId: SESSION_1 }}>
        <Probe />
      </ChatPaneScopeProvider>,
    );
    expect(getByTestId("probe").textContent).toBe(`${BOT_A}|${SESSION_1}`);
  });

  it("falls back to the global selection with no scope (the 1:1 path)", () => {
    useAgentStore.setState({ selectedAgentId: BOT_B });
    seedStores();
    const { getByTestId } = render(<Probe />);
    expect(getByTestId("probe").textContent).toBe(`${BOT_B}|${SESSION_2}`);
  });

  it("hands non-React callers the pane's agent, and forgets it on unmount", () => {
    // A group selection clears `selectedAgentId` (MiddleChatPane does that on
    // purpose), so the mirror is the ONLY way a link click or a file watch
    // inside a member tab knows which bot it belongs to.
    useAgentStore.setState({ selectedAgentId: null });
    seedStores();
    const { unmount } = render(
      <ChatPaneScopeProvider value={{ agentId: BOT_A, sessionId: SESSION_1 }}>
        <Probe />
      </ChatPaneScopeProvider>,
    );
    expect(currentPaneAgentId()).toBe(BOT_A);
    unmount();
    // Stale mirror after the tab closes would send the next 1:1 interaction to
    // a bot nobody is looking at.
    expect(currentPaneAgentId()).toBeNull();
  });
});

describe("non-React readers follow the pane, not the global selection", () => {
  // Same source-assertion trade-off as below: these three are called from
  // timers / event handlers, so each one's only contract is "which accessor it
  // reads". `selectedAgentId` is null on a group page, so reading the store
  // directly silently does nothing there.
  it.each([
    ["the chat markdown link handler", "src/components/editor/markdownLinkResolver.ts"],
    ["the visible-tree watch reporter", "src/lib/workspaceFsWatch.ts"],
    ["the visual-canvas auto-open", "src/lib/workspaceFsEvents.ts"],
  ])("%s asks the pane", (_label, rel) => {
    const text = readFileSync(resolve(__dirname, "../../..", rel), "utf8");
    expect(text).toContain("currentPaneAgentId");
  });
});

describe("GroupChatPanel opens member sessions in its own strip", () => {
  // A source assertion because the behaviour is "which store call the capsule
  // click makes" — mounting the panel to click a real capsule drags the whole
  // transcript harness in. What it guards is the exact regression: the old
  // drill called `selectAgent`, which left the group surface entirely.
  const src = readFileSync(resolve(__dirname, "GroupChatPanel.tsx"), "utf8");

  it("opens a group tab instead of selecting the agent", () => {
    expect(src).toContain("openGroupExecTab");
    expect(src).not.toMatch(/selectAgent\s*\(/);
  });

  it("renders the group strip with a pinned tab", () => {
    expect(src).toContain("<GroupChatTabBar");
    expect(src).toContain('t("groupChat.tabLabel")');
  });
});
