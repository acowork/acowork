/**
 * The sidebar foot row has TWO click targets: the identity (avatar + name)
 * opens the account menu, the gear opens the Settings dialog. They used to
 * be ONE button, so both answers sat behind the same gesture.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn().mockResolvedValue({ enrolled: true }) }));
vi.mock("../common/ToastProvider", () => ({ useToast: () => ({ addToast: vi.fn() }), showToast: vi.fn() }));
vi.mock("./AgentLibraryDialog", () => ({ AgentLibraryDialog: () => null }));
vi.mock("./CloneDialog", () => ({ CloneDialog: () => null }));
vi.mock("./PermissionDialog", () => ({ PermissionDialog: () => null }));
vi.mock("./PublishWizard", () => ({ PublishWizard: () => null }));
vi.mock("./CreateWizard", () => ({ CreateWizard: () => null }));
vi.mock("../user-list/UserList", () => ({ UserList: () => null }));
vi.mock("../chat/NewGroupDialog", () => ({ NewGroupDialog: () => null }));
vi.mock("../common/OverlayScrollbar", () => ({ OverlayScrollbar: ({ children }: { children: React.ReactNode }) => <div>{children}</div> }));
vi.mock("../common/AgentAvatar", () => ({ AgentAvatar: () => null }));
vi.mock("../nodes/RemoteNodeEnrollDialog", () => ({ RemoteNodeEnrollDialog: () => null }));

import { AgentList } from "./AgentList";
import { useAgentStore } from "../../stores/agentStore";
import { useSettingsStore } from "../../stores/settingsStore";
import { useProjectGroupStore } from "../../stores/projectGroupStore";
import { useChatStore } from "../../stores/chatStore";
import { useAgentInboxStore } from "../../stores/agentInboxStore";

beforeEach(() => {
  useSettingsStore.setState({ gatewayMode: "local" });
  useAgentStore.setState({
    loading: false,
    selectedAgentId: null,
    agents: {},
    nodes: [],
    fetchAgents: vi.fn().mockResolvedValue(undefined),
    fetchNodes: vi.fn().mockResolvedValue(undefined),
  });
  useProjectGroupStore.setState({ fetchGroups: vi.fn().mockResolvedValue(undefined) });
  useChatStore.setState({ agentStates: {} });
  useAgentInboxStore.setState({
    unread: {},
    unreadBySession: {},
    visibleAgentId: null,
    visibleSessions: {},
    pairVisibility: null,
  });
});
afterEach(cleanup);

describe("AgentList account row", () => {
  it("opens the account menu from the identity, not from the gear", () => {
    const onOpenSettings = vi.fn();
    render(<AgentList onOpenSettings={onOpenSettings} />);

    // The gear opens Settings on its own.
    fireEvent.click(screen.getByLabelText("navBar.settings"));
    expect(onOpenSettings).toHaveBeenCalledTimes(1);

    // The identity opens the menu instead.
    fireEvent.click(screen.getByLabelText("account.menuAriaLabel"));
    expect(screen.getByText("account.switchAccount")).toBeTruthy();
    expect(screen.getByText("agentList.createLocalNode")).toBeTruthy();
    expect(screen.getByText("agentList.enrollRemoteNode")).toBeTruthy();
    expect(screen.getByText("navBar.settings")).toBeTruthy();
  });

  it("nests the gateway and theme pickers as a second page of the menu", () => {
    // Both used to be icon buttons in the title bar. They are two nested
    // pages now: the row swaps the menu's contents instead of closing it
    // (`keepOpen`), and each list writes the same store the old popovers did.
    render(<AgentList />);
    fireEvent.click(screen.getByLabelText("account.menuAriaLabel"));

    fireEvent.click(screen.getByText("titleBar.switchGatewayServer"));
    // Still open, showing addresses + a way back.
    expect(screen.getByText("common.back")).toBeTruthy();
    expect(screen.queryByText("account.switchAccount")).toBeNull();
    expect(screen.getByText(useSettingsStore.getState().gatewayUrl)).toBeTruthy();

    fireEvent.click(screen.getByText("common.back"));
    expect(screen.getByText("account.switchAccount")).toBeTruthy();

    fireEvent.click(screen.getByText("titleBar.switchTheme"));
    expect(screen.getByText("settings.light")).toBeTruthy();
    expect(screen.getByText("settings.dark")).toBeTruthy();
    expect(screen.getByText("settings.system")).toBeTruthy();

    fireEvent.click(screen.getByText("settings.dark"));
    expect(useSettingsStore.getState().theme).toBe("dark");
  });

  it("lists theme mode and colour theme in one menu; a pick keeps it open", () => {
    render(<AgentList />);
    fireEvent.click(screen.getByLabelText("account.menuAriaLabel"));
    fireEvent.click(screen.getByText("titleBar.switchTheme"));

    // Two groups in ONE list, each with its own caption.
    expect(screen.getByText("settings.theme")).toBeTruthy();
    expect(screen.getByText("settings.themePack")).toBeTruthy();
    expect(screen.getByText("settings.themeDefault")).toBeTruthy();

    // A pick does not close the menu — the other group is still one click away.
    fireEvent.click(screen.getByText("settings.dark"));
    expect(useSettingsStore.getState().theme).toBe("dark");
    expect(screen.getByText("settings.themePack")).toBeTruthy();

    fireEvent.click(screen.getByText("Clay"));
    expect(document.documentElement.getAttribute("data-theme-pack")).toBe("clay");
    expect(screen.getByText("settings.themePack")).toBeTruthy();

    // Back leaves the list for the root page.
    fireEvent.click(screen.getByText("common.back"));
    expect(screen.getByText("account.switchAccount")).toBeTruthy();
  });

  it("shows the accent colours in the same theme page, 4 × 3", () => {
    render(<AgentList />);
    fireEvent.click(screen.getByLabelText("account.menuAriaLabel"));
    fireEvent.click(screen.getByText("titleBar.switchTheme"));

    expect(screen.getByText("settings.accentColor")).toBeTruthy();
    const grid = document.querySelector(".context-menu-content .grid") as HTMLElement;
    expect(grid).toBeTruthy();
    expect(grid.className).toContain("grid-cols-4");
    // Eleven presets plus the custom slot.
    expect(grid.querySelectorAll("button").length).toBe(12);

    fireEvent.click(screen.getByLabelText("accentColors.blue"));
    expect(useSettingsStore.getState().accentColor).toBe("#3b82f6");
    // Picking a colour leaves the menu open — the other groups stay reachable.
    expect(screen.getByText("settings.themePack")).toBeTruthy();
  });

  it("puts card style on the same theme page as a two-option capsule", () => {
    render(<AgentList />);
    fireEvent.click(screen.getByLabelText("account.menuAriaLabel"));
    fireEvent.click(screen.getByText("titleBar.switchTheme"));

    expect(screen.getByText("settings.cardStyle")).toBeTruthy();
    const flat = screen.getByTestId("account-card-style-flat");
    const shadow = screen.getByTestId("account-card-style-shadow");
    expect(flat).toBeTruthy();
    expect(shadow).toBeTruthy();
    // Same width as the accent grid — the two options share one row.
    expect(flat.closest('[role="radiogroup"]')?.className).toContain("w-[168px]");

    fireEvent.click(shadow);
    expect(useSettingsStore.getState().cardStyle).toBe("shadow");
    // Pick keeps the menu open so accent / packs stay one click away.
    expect(screen.getByText("settings.accentColor")).toBeTruthy();

    fireEvent.click(flat);
    expect(useSettingsStore.getState().cardStyle).toBe("flat");
  });
});
