import { beforeEach, describe, expect, it } from "vitest";
import {
    MAX_ALIVE_HOSTED_APPS,
    openAlivePool,
    useLayoutStore,
} from "./layoutStore";

describe("layoutStore hosted app navigation", () => {
    beforeEach(() => {
        useLayoutStore.setState({
            hostedAppId: null,
            aliveHostedAppIds: [],
            aliveHostedAppMru: [],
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
        expect(s.aliveHostedAppMru).toEqual(["figcraft"]);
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
        expect(s.aliveHostedAppMru).toEqual([]);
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

    it(`evicts the least-recently-used alive app beyond ${MAX_ALIVE_HOSTED_APPS}`, () => {
        const ids = ["a", "b", "c", "d", "e", "f", "g"];
        for (const id of ids) {
            useLayoutStore.getState().requestOpenHostedApp(id);
        }
        // Cap is 6: opening g evicts LRU a; mount order drops a, keeps b…g.
        expect(useLayoutStore.getState().aliveHostedAppIds).toEqual([
            "b",
            "c",
            "d",
            "e",
            "f",
            "g",
        ]);
        expect(useLayoutStore.getState().aliveHostedAppMru).toEqual([
            "b",
            "c",
            "d",
            "e",
            "f",
            "g",
        ]);
        expect(useLayoutStore.getState().hostedAppId).toBe("g");
    });

    it("focus switch does not reorder mount list or replace its identity", () => {
        useLayoutStore.getState().requestOpenHostedApp("wordcraft");
        useLayoutStore.getState().requestOpenHostedApp("deckcraft");
        const mountBefore = useLayoutStore.getState().aliveHostedAppIds;
        expect(mountBefore).toEqual(["wordcraft", "deckcraft"]);

        useLayoutStore.getState().requestOpenHostedApp("wordcraft");
        const after = useLayoutStore.getState();
        expect(after.hostedAppId).toBe("wordcraft");
        expect(after.aliveHostedAppIds).toEqual(["wordcraft", "deckcraft"]);
        // Same array identity → AppLayout pool effect must not re-fire.
        expect(after.aliveHostedAppIds).toBe(mountBefore);
        expect(after.aliveHostedAppMru).toEqual(["deckcraft", "wordcraft"]);
    });

    it("evicts by MRU after a focus touch, not by mount order", () => {
        // Fill the pool, then touch the oldest so a mid-list id becomes LRU.
        for (const id of ["a", "b", "c", "d", "e", "f"]) {
            useLayoutStore.getState().requestOpenHostedApp(id);
        }
        // Touch a → a becomes MRU; b is LRU despite still first in mount order.
        useLayoutStore.getState().requestOpenHostedApp("a");
        useLayoutStore.getState().requestOpenHostedApp("g");
        expect(useLayoutStore.getState().aliveHostedAppIds).toEqual([
            "a",
            "c",
            "d",
            "e",
            "f",
            "g",
        ]);
        expect(useLayoutStore.getState().aliveHostedAppMru).toEqual([
            "c",
            "d",
            "e",
            "f",
            "a",
            "g",
        ]);
        expect(useLayoutStore.getState().hostedAppId).toBe("g");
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

describe("openAlivePool", () => {
    it("appends new ids and leaves existing mount order alone on re-focus", () => {
        const first = openAlivePool([], [], "wordcraft");
        expect(first).toEqual({
            alive: ["wordcraft"],
            mru: ["wordcraft"],
            evicted: [],
        });
        const second = openAlivePool(first.alive, first.mru, "deckcraft");
        expect(second.alive).toEqual(["wordcraft", "deckcraft"]);
        const refocus = openAlivePool(second.alive, second.mru, "wordcraft");
        expect(refocus.alive).toEqual(["wordcraft", "deckcraft"]);
        expect(refocus.mru).toEqual(["deckcraft", "wordcraft"]);
        expect(refocus.evicted).toEqual([]);
    });
});
