import { describe, expect, it, vi } from "vitest";
import type { AppDto } from "./apps-api";

vi.mock("./config", () => ({
    getGatewayUrl: () => "http://127.0.0.1:19876",
}));

import { appFontsBase, deriveHostedUiState, hostVersion } from "./appUiCache";

function app(partial: Partial<AppDto> & Pick<AppDto, "id">): AppDto {
    return {
        name: partial.id,
        version: "1.0.0",
        description: "",
        icon: "",
        builtin: false,
        enabled: true,
        status: "ready",
        port: 1,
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
        installed_version: "1.0.0",
        ...partial,
    };
}

describe("deriveHostedUiState", () => {
    it("returns not_installed without a host app", () => {
        expect(deriveHostedUiState(null, null)).toBe("not_installed");
    });

    it("returns hidden when the local flag is set", () => {
        expect(
            deriveHostedUiState(app({ id: "x" }), { versions: ["1.0.0"], hidden: true }),
        ).toBe("hidden");
    });

    it("returns ready when the current version is cached", () => {
        expect(
            deriveHostedUiState(app({ id: "x" }), { versions: ["1.0.0"], hidden: false }),
        ).toBe("ready");
    });

    it("returns backend_only when the host is installed but UI is not", () => {
        expect(
            deriveHostedUiState(app({ id: "x" }), { versions: [], hidden: false }),
        ).toBe("backend_only");
    });

    it("returns ui_stale when a different version is cached", () => {
        expect(
            deriveHostedUiState(
                app({ id: "x", installed_version: "2.0.0" }),
                { versions: ["1.0.0"], hidden: false },
            ),
        ).toBe("ui_stale");
    });
});

describe("hostVersion", () => {
    it("prefers installed_version over manifest version", () => {
        expect(hostVersion(app({ id: "x", installed_version: "2.0.0", version: "1.0.0" }))).toBe(
            "2.0.0",
        );
    });
});

describe("appFontsBase", () => {
    it("points at the Gateway app root (fonts channel parent)", () => {
        expect(appFontsBase("figcraft")).toBe("http://127.0.0.1:19876/api/apps/figcraft");
    });
});
