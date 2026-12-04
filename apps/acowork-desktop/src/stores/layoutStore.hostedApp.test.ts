import { beforeEach, describe, expect, it } from "vitest";
import { MAX_ALIVE_HOSTED_APPS, useLayoutStore } from "./layoutStore";

describe("layoutStore hosted app navigation", () => {
    beforeEach(() => {
        useLayoutStore.setState({
            hostedAppId: null,
            aliveHostedAppIds: [],
            openHostedAppRequestSeq: 0,
            openHostedAppRequestId: null,
            navViewRequestSeq: 0,
            navViewRequest: null,
            hostedAppsEpoch: 0,
            dockedAppIds: [],
        });
        localStorage.clear();
    });

    it("requestOpenHostedApp switches to app view, records id, and keeps it alive", () => {
        useLayoutStore.getState().requestOpenHostedApp("figcraft");
        const s = useLayoutStore.getState();
        expect(s.hostedAppId).toBe("figcraft");
        expect(s.aliveHostedAppIds).toEqual(["figcraft"]);
        expect(s.openHostedAppRequestId).toBe("figcraft");
        expect(s.openHostedAppRequestSeq).toBe(1);
        expect(s.navViewRequest).toBe("app");
        expect(s.navViewRequestSeq).toBe(1);
    });

    it("requestNavView to a built-in keeps the hosted session alive", () => {
        useLayoutStore.getState().requestOpenHostedApp("figcraft");
        useLayoutStore.getState().requestNavView("chat");
        const s = useLayoutStore.getState();
        expect(s.hostedAppId).toBe("figcraft");
        expect(s.aliveHostedAppIds).toEqual(["figcraft"]);
        expect(s.navViewRequest).toBe("chat");
    });

    it("quitHostedApp tears down the session and leaves the app slot when none remain", () => {
        useLayoutStore.getState().requestOpenHostedApp("figcraft");
        const seq = useLayoutStore.getState().navViewRequestSeq;
        useLayoutStore.getState().quitHostedApp("figcraft");
        const s = useLayoutStore.getState();
        expect(s.hostedAppId).toBeNull();
        expect(s.aliveHostedAppIds).toEqual([]);
        expect(s.navViewRequest).toBe("extensions");
        expect(s.navViewRequestSeq).toBe(seq + 1);
    });

    it("quitHostedApp focuses the most recent remaining alive app", () => {
        useLayoutStore.getState().requestOpenHostedApp("figcraft");
        useLayoutStore.getState().requestOpenHostedApp("wordcraft");
        useLayoutStore.getState().quitHostedApp("wordcraft");
        const s = useLayoutStore.getState();
        expect(s.hostedAppId).toBe("figcraft");
        expect(s.aliveHostedAppIds).toEqual(["figcraft"]);
        expect(s.navViewRequest).toBe("app"); // last open request, not extensions
    });

    it(`evicts the oldest alive app beyond ${MAX_ALIVE_HOSTED_APPS}`, () => {
        useLayoutStore.getState().requestOpenHostedApp("a");
        useLayoutStore.getState().requestOpenHostedApp("b");
        useLayoutStore.getState().requestOpenHostedApp("c");
        expect(useLayoutStore.getState().aliveHostedAppIds).toEqual(["b", "c"]);
        expect(useLayoutStore.getState().hostedAppId).toBe("c");
    });

    it("setAppDocked docks once, undocks, and persists the list", () => {
        const { setAppDocked } = useLayoutStore.getState();
        setAppDocked("figcraft", true);
        setAppDocked("figcraft", true);
        expect(useLayoutStore.getState().dockedAppIds).toEqual(["figcraft"]);
        expect(JSON.parse(localStorage.getItem("acowork.dockedAppIds")!)).toEqual([
            "figcraft",
        ]);

        setAppDocked("figcraft", false);
        expect(useLayoutStore.getState().dockedAppIds).toEqual([]);
        expect(JSON.parse(localStorage.getItem("acowork.dockedAppIds")!)).toEqual([]);
    });

    it("bumpHostedAppsEpoch increments", () => {
        useLayoutStore.getState().bumpHostedAppsEpoch();
        expect(useLayoutStore.getState().hostedAppsEpoch).toBe(1);
    });
});
