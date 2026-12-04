import { describe, expect, it } from "vitest";
import { appUiAllowsOpen } from "./ensureAppUi";

describe("appUiAllowsOpen", () => {
    it("allows ready and ui_stale only", () => {
        expect(appUiAllowsOpen("ready")).toBe(true);
        expect(appUiAllowsOpen("ui_stale")).toBe(true);
        expect(appUiAllowsOpen("backend_only")).toBe(false);
        expect(appUiAllowsOpen("hidden")).toBe(false);
        expect(appUiAllowsOpen("not_installed")).toBe(false);
    });
});
