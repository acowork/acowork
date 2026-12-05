import { describe, expect, it } from "vitest";
import type { AppDto } from "../../lib/apps-api";
import { appsForTreeLeaves, appsWithLocalUi } from "./AppsTreeLeaves";

function app(partial: Partial<AppDto> & Pick<AppDto, "id">): AppDto {
  return {
    name: partial.id,
    version: "1.0.0",
    installed_version: "1.0.0",
    description: "",
    icon: "",
    builtin: false,
    enabled: true,
    status: "ready",
    port: 18090,
    runtime: "generic",
    mcp_path: "/mcp",
    mcp_gateway_path: `/api/apps/${partial.id}/mcp`,
    mcp_url: null,
    ui_path: "/ui/",
    ui_mode: "webview",
    nav_label: partial.id,
    nav_icon: "",
    nav_order: 40,
    health_path: "/health",
    permissions: [],
    ...partial,
  };
}

describe("appsWithLocalUi", () => {
  it("hides webview apps with no local UI cache", () => {
    const apps = [app({ id: "figcraft" }), app({ id: "pm", builtin: true })];
    expect(appsWithLocalUi(apps, new Map()).map((a) => a.id)).toEqual([]);
  });

  it("keeps webview apps whose matching version is cached", () => {
    const apps = [app({ id: "figcraft" })];
    const ui = new Map([["figcraft", { versions: ["1.0.0"], hidden: false }]]);
    expect(appsWithLocalUi(apps, ui).map((a) => a.id)).toEqual(["figcraft"]);
  });

  it("keeps ui_stale (older local UI still openable)", () => {
    const apps = [app({ id: "figcraft", installed_version: "2.0.0" })];
    const ui = new Map([["figcraft", { versions: ["1.0.0"], hidden: false }]]);
    expect(appsWithLocalUi(apps, ui).map((a) => a.id)).toEqual(["figcraft"]);
  });

  it("drops hidden local UI and tree-shell natives", () => {
    const apps = [
      app({ id: "figcraft" }),
      app({ id: "doc", builtin: true, ui_mode: "native" }),
    ];
    const ui = new Map([["figcraft", { versions: ["1.0.0"], hidden: true }]]);
    expect(appsWithLocalUi(apps, ui).map((a) => a.id)).toEqual([]);
  });
});

describe("appsForTreeLeaves", () => {
  it("lists installed non-builtin apps and skips Docs/Projects natives", () => {
    const apps = [
      app({ id: "wordcraft", nav_order: 20, nav_label: "Wordcraft" }),
      app({ id: "doc", builtin: true, ui_mode: "native" }),
      app({ id: "pm", builtin: true, ui_mode: "native" }),
      app({ id: "figcraft", nav_order: 10, nav_label: "FigCraft" }),
      app({ id: "disabled", enabled: false }),
    ];
    expect(appsForTreeLeaves(apps).map((a) => a.id)).toEqual([
      "figcraft",
      "wordcraft",
    ]);
  });
});
