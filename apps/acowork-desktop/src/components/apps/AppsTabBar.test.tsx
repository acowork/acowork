import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import type { AppDto } from "../../lib/apps-api";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { AppsTabBar } from "./AppsTabBar";

function app(id: string, name: string): AppDto {
  return {
    id,
    name,
    version: "1.0.0",
    description: "",
    icon: "",
    builtin: false,
    enabled: true,
    status: "ready",
    port: 1,
    runtime: "generic",
    mcp_path: "/mcp",
    mcp_gateway_path: "/api/apps/x/mcp",
    mcp_url: null,
    ui_path: "/ui/",
    ui_mode: "webview",
    nav_label: name,
    nav_icon: "",
    nav_order: 0,
    health_path: "/health",
    permissions: [],
  };
}

describe("AppsTabBar", () => {
  it("pins Home and lists open apps with close", () => {
    const onSelectHome = vi.fn();
    const onSelectApp = vi.fn();
    const onCloseApp = vi.fn();
    render(
      <AppsTabBar
        homeActive={false}
        openApps={[app("wordcraft", "WordCraft"), app("figcraft", "FigCraft")]}
        focusedAppId="wordcraft"
        onSelectHome={onSelectHome}
        onSelectApp={onSelectApp}
        onCloseApp={onCloseApp}
      />,
    );
    expect(screen.getByTestId("apps-tab-bar")).toBeTruthy();
    fireEvent.click(screen.getByText("extensions.homeTab"));
    expect(onSelectHome).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByText("FigCraft"));
    expect(onSelectApp).toHaveBeenCalledWith("figcraft");
    fireEvent.click(screen.getAllByLabelText("extensions.closeAppTab")[0]!);
    expect(onCloseApp).toHaveBeenCalledWith("wordcraft");
  });
});
