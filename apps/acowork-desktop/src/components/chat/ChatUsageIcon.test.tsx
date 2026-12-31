// @vitest-environment jsdom
/**
 * ChatUsageIcon — ADR-135 chat-host context usage on Chat composers.
 *
 * Locked behaviors:
 * - empty agent roster → render nothing;
 * - 1:1 with a resolved host → ContextUsageIcon (chat role);
 * - group with resolved hosts → summary list, one row per bot with the
 *   avatar · name · ring · percent · used/window column order locked;
 * - unresolved host → render nothing (no dead gauge).
 */
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ChatUsageIcon } from "./ChatUsageIcon";
import { useAgentStore } from "../../stores/agentStore";
import { useChatStore } from "../../stores/chatStore";

const mocks = vi.hoisted(() => ({
  resolveChatHostSessionId: vi.fn(),
}));

vi.mock("../../lib/chatHostSession", () => ({
  resolveChatHostSessionId: mocks.resolveChatHostSessionId,
  peekChatHostSessionId: () => null,
  rememberChatHostSessionId: vi.fn(),
}));

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

vi.mock("./ContextUsageIcon", () => ({
  ContextUsageIcon: ({
    agentId,
    sessionId,
    role,
  }: {
    agentId: string;
    sessionId: string;
    role?: string;
  }) => (
    <div
      data-testid="context-usage"
      data-agent={agentId}
      data-session={sessionId}
      data-role={role}
    />
  ),
}));

describe("ChatUsageIcon", () => {
  let fetchSessionStateMock: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    mocks.resolveChatHostSessionId.mockReset();
    useAgentStore.setState({ agents: {} } as never);
    fetchSessionStateMock = vi.fn().mockResolvedValue(undefined);
    useChatStore.setState({
      agentStates: {},
      fetchSessionState: (...a: unknown[]) =>
        fetchSessionStateMock(...(a as [])),
    } as Partial<ReturnType<typeof useChatStore.getState>> as never);
    // ADR-137 D12: the popover reads the group's routing spend on open.
    // Default = no usage recorded; the route tests below override it.
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue({ ok: false, json: async () => null }),
    );
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("renders nothing when the chat has no agent participants", () => {
    const { container } = render(
      <ChatUsageIcon agentIds={[]} chatSessionId="c-1" />,
    );
    expect(container.firstChild).toBeNull();
  });

  it("1:1 renders ContextUsageIcon once the host session resolves", async () => {
    mocks.resolveChatHostSessionId.mockResolvedValue("host-sid-1");
    render(
      <ChatUsageIcon agentIds={["agent-x"]} chatSessionId="c-1" />,
    );
    await waitFor(() => {
      expect(screen.getByTestId("context-usage")).toBeTruthy();
    });
    const el = screen.getByTestId("context-usage");
    expect(el.getAttribute("data-agent")).toBe("agent-x");
    expect(el.getAttribute("data-session")).toBe("host-sid-1");
    expect(el.getAttribute("data-role")).toBe("chat");
    await waitFor(() => {
      expect(fetchSessionStateMock).toHaveBeenCalledWith("agent-x", "host-sid-1");
    });
  });

  it("1:1 renders on an ADR-100 bound primary host when chat/resolve 404s", async () => {
    // The real 1:1 case: the round runs in the bound primary execution
    // session, so `chat/resolve` answers nothing and the subagent map stays
    // empty. Reading the map alone left the composer with no control at all.
    mocks.resolveChatHostSessionId.mockResolvedValue(null);
    useAgentStore.setState({
      agents: {
        "agent-x": {
          meta: { lifecycle: "sessions_ready" },
          sessions: [{ session_id: "primary-1", chat_session_id: "c-1" }],
        },
      },
    } as never);
    render(<ChatUsageIcon agentIds={["agent-x"]} chatSessionId="c-1" />);
    await waitFor(() => {
      expect(screen.getByTestId("context-usage")).toBeTruthy();
    });
    expect(
      screen.getByTestId("context-usage").getAttribute("data-session"),
    ).toBe("primary-1");
  });

  it("1:1 stays hidden while the host is unresolved", async () => {
    mocks.resolveChatHostSessionId.mockResolvedValue(null);
    const { container } = render(
      <ChatUsageIcon agentIds={["agent-x"]} chatSessionId="c-1" />,
    );
    await waitFor(() => {
      expect(mocks.resolveChatHostSessionId).toHaveBeenCalled();
    });
    expect(container.querySelector("[data-testid='context-usage']")).toBeNull();
  });

  it("group shows one summary row per bot with usage", async () => {
    mocks.resolveChatHostSessionId.mockImplementation(async (agentId: string) => {
      if (agentId === "a-1") return "host-1";
      if (agentId === "a-2") return "host-2";
      return null;
    });
    useChatStore.setState({
      agentStates: {
        "a-1": {
          sessionStates: {
            "host-1": {
              contextUsage: {
                usage_percent: 42,
                total_tokens: 4200,
                context_window: 10000,
                input_tokens: 0,
                output_tokens: 0,
                usable_context: 10000,
              },
            },
          },
        },
        "a-2": {
          sessionStates: {
            "host-2": {
              contextUsage: {
                usage_percent: 10,
                total_tokens: 1000,
                context_window: 10000,
                input_tokens: 0,
                output_tokens: 0,
                usable_context: 10000,
              },
            },
          },
        },
      },
    } as never);

    render(
      <ChatUsageIcon
        agentIds={["a-1", "a-2"]}
        chatSessionId="group-1"
        resolveWho={(id) =>
          id === "a-1" ? { name: "BotA" } : { name: "BotB" }
        }
      />,
    );

    await waitFor(() => {
      expect(screen.getByLabelText("chatUsage.ariaLabel")).toBeTruthy();
    });
    fireEvent.mouseEnter(screen.getByLabelText("chatUsage.ariaLabel"));
    await waitFor(() => {
      expect(screen.getByRole("dialog", { name: "chatUsage.title" })).toBeTruthy();
    });
    const dialog = screen.getByRole("dialog", { name: "chatUsage.title" });
    expect(dialog.textContent).toContain("BotA");
    expect(dialog.textContent).toContain("BotB");
    expect(dialog.textContent).toContain("42");
    // Column contract: avatar · name · ring+percent · used / window. The ring
    // must sit against its percentage, never ahead of the name.
    const rows = dialog.querySelectorAll("[data-testid='bot-usage-row']");
    expect(rows).toHaveLength(2);
    const cells = Array.from(rows[0].children);
    expect(cells[0].tagName.toLowerCase()).toMatch(/^(img|div)$/);
    expect(cells[0].querySelector("svg")).toBeNull();
    expect(cells[1].textContent).toBe("BotA");
    expect(cells[2].querySelector("svg")).toBeTruthy();
    expect(cells[2].textContent).toBe("42.0%");
    expect(cells[3].textContent).toContain("4.2K");
    expect(cells[3].textContent).toContain("10.0K");
    // No five-category labels in the group summary.
    expect(dialog.textContent).not.toContain("contextUsage.categories.systemPrompt");
    expect(dialog.textContent).not.toContain("contextUsage.categories.tools");
    // No billable routing judgement → no route row (a zero is not a fact).
    expect(dialog.querySelector("[data-testid='route-usage']")).toBeNull();
  });

  it("group shows the routing spend as one cumulative total, no window", async () => {
    mocks.resolveChatHostSessionId.mockImplementation(async (agentId: string) =>
      agentId === "a-1" ? "host-1" : null,
    );
    useChatStore.setState({
      agentStates: {
        "a-1": {
          sessionStates: {
            "host-1": {
              contextUsage: {
                usage_percent: 42,
                total_tokens: 4200,
                context_window: 10000,
                input_tokens: 0,
                output_tokens: 0,
                usable_context: 10000,
              },
            },
          },
        },
      },
    } as never);
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue({
        ok: true,
        json: async () => ({
          route_usage: { calls: 2, prompt_tokens: 1200, completion_tokens: 40 },
        }),
      }),
    );

    // A two-bot roster: the group surface (the 1:1 composer reuses the
    // execute menu and never shows this row).
    render(<ChatUsageIcon agentIds={["a-1", "a-2"]} chatSessionId="group-1" />);
    await waitFor(() => {
      expect(screen.getByLabelText("chatUsage.ariaLabel")).toBeTruthy();
    });
    fireEvent.mouseEnter(screen.getByLabelText("chatUsage.ariaLabel"));
    const row = await screen.findByTestId("route-usage");
    expect(row.textContent).toContain("chatUsage.route");
    expect(row.textContent).toContain("chatUsage.routeTotal");
    expect(row.textContent).toContain("1.2K");
    // Read through the same route the settings panel uses.
    const [url] = vi.mocked(fetch).mock.calls.at(-1) as unknown as [string];
    expect(url).toMatch(/\/api\/chat-sessions\/group-1\/route$/);
  });
});
