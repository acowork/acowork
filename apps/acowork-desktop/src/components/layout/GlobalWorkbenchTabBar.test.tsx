import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import type { AppDto } from "../../lib/apps-api";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { GlobalWorkbenchTabBar } from "./GlobalWorkbenchTabBar";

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

describe("GlobalWorkbenchTabBar", () => {
  it("pins Docs|Apps then open files then open apps", () => {
    const onSelectDocs = vi.fn();
    const onSelectApps = vi.fn();
    const onSelectFile = vi.fn();
    const onSelectApp = vi.fn();
    const onCloseFile = vi.fn();
    const onCloseApp = vi.fn();
    const onTogglePanel = vi.fn();

    render(
      <GlobalWorkbenchTabBar
        focus={{ kind: "file", id: "d1" }}
        openFiles={[
          { id: "d1", label: "Brief.md", dirty: true },
          { id: "d2", label: "Notes.md" },
        ]}
        openApps={[app("wordcraft", "WordCraft"), app("figcraft", "FigCraft")]}
        panelOpen={false}
        onTogglePanel={onTogglePanel}
        onSelectDocs={onSelectDocs}
        onSelectApps={onSelectApps}
        onSelectFile={onSelectFile}
        onSelectApp={onSelectApp}
        onCloseFile={onCloseFile}
        onCloseApp={onCloseApp}
      />,
    );

    const bar = screen.getByTestId("global-workbench-tab-bar");
    expect(bar).toBeTruthy();
    expect(bar.className).toContain("min-h-[var(--ui-list-header-h)]");
    expect(bar.className).not.toMatch(/\bpt-\[5px\]|\bpb-1\b|min-h-\[42px\]/);
    expect(screen.getByText("workbench.docsTab")).toBeTruthy();
    expect(screen.getByText("workbench.appsTab")).toBeTruthy();
    expect(screen.getByText("• Brief.md")).toBeTruthy();

    fireEvent.click(screen.getByText("workbench.docsTab"));
    expect(onSelectDocs).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByText("workbench.appsTab"));
    expect(onSelectApps).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByText("Notes.md"));
    expect(onSelectFile).toHaveBeenCalledWith("d2");
    fireEvent.click(screen.getByText("FigCraft"));
    expect(onSelectApp).toHaveBeenCalledWith("figcraft");
    fireEvent.click(screen.getAllByLabelText("doc.closeFileTab")[0]!);
    expect(onCloseFile).toHaveBeenCalledWith("d1");
    fireEvent.click(screen.getAllByLabelText("extensions.closeAppTab")[0]!);
    expect(onCloseApp).toHaveBeenCalledWith("wordcraft");
    fireEvent.click(screen.getByTestId("global-workbench-panel-toggle"));
    expect(onTogglePanel).toHaveBeenCalledTimes(1);
  });

  it("hides the Doc Settings toggle when Apps has no panel", () => {
    render(
      <GlobalWorkbenchTabBar
        focus={{ kind: "apps" }}
        openFiles={[]}
        openApps={[]}
        panelOpen={false}
        onSelectDocs={vi.fn()}
        onSelectApps={vi.fn()}
        onSelectFile={vi.fn()}
        onSelectApp={vi.fn()}
        onCloseFile={vi.fn()}
        onCloseApp={vi.fn()}
      />,
    );

    expect(screen.queryByTestId("global-workbench-panel-toggle")).toBeNull();
  });
});
