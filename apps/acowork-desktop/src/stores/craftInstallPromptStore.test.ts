import { describe, it, expect, beforeEach } from "vitest";
import {
    craftInstallCapsuleSessions,
    useCraftInstallPromptStore,
} from "./craftInstallPromptStore";

beforeEach(() => {
    useCraftInstallPromptStore.getState().dismissAll();
});

describe("craftInstallPromptStore multi-session", () => {
    it("background before install accepts the prompt and shows a capsule immediately", async () => {
        const store = useCraftInstallPromptStore.getState();
        const id = store.show({
            appId: "wordcraft",
            appName: "WordCraft",
            fileName: "a.docx",
        });
        const decision = store.waitDecision(id);
        useCraftInstallPromptStore.getState().background(id);
        await expect(decision).resolves.toBe(true);
        const next = useCraftInstallPromptStore.getState();
        expect(next.dialogId).toBeNull();
        expect(next.sessions[id]).toMatchObject({
            backgrounded: true,
            installing: true,
            info: { appId: "wordcraft" },
        });
        expect(craftInstallCapsuleSessions(next.sessions).map((s) => s.id)).toEqual([id]);
    });

    it("background on a failed install parks the error without retrying", async () => {
        const store = useCraftInstallPromptStore.getState();
        const id = store.show({
            appId: "wordcraft",
            appName: "WordCraft",
            fileName: "a.docx",
        });
        const decision = store.waitDecision(id);
        store.setProgress(id, { installing: false, error: "boom" });
        // waitDecision is pending again after a failed attempt in ensureCraftThenOpen;
        // simulate that by leaving _resolve set while error is set.
        useCraftInstallPromptStore.getState().background(id);
        // Must NOT resolve(true) — that would auto-retry.
        let settled = false;
        void decision.then(() => {
            settled = true;
        });
        await Promise.resolve();
        expect(settled).toBe(false);
        expect(useCraftInstallPromptStore.getState().sessions[id]).toMatchObject({
            backgrounded: true,
            error: "boom",
            installing: false,
        });
        // Clean up the dangling waiter.
        useCraftInstallPromptStore.getState().cancel(id);
        await expect(decision).resolves.toBe(false);
    });

    it("background while installing keeps the job and reopen restores the dialog", () => {
        const store = useCraftInstallPromptStore.getState();
        const id = store.show({
            appId: "wordcraft",
            appName: "WordCraft",
            fileName: "a.docx",
        });
        store.setProgress(id, {
            installing: true,
            error: null,
            job: { phase: "download", received_bytes: 10, total_bytes: 100 },
        });
        store.background(id);
        expect(useCraftInstallPromptStore.getState().dialogId).toBeNull();
        expect(useCraftInstallPromptStore.getState().sessions[id]).toMatchObject({
            backgrounded: true,
            installing: true,
        });
        useCraftInstallPromptStore.getState().reopen(id);
        expect(useCraftInstallPromptStore.getState().dialogId).toBe(id);
        expect(useCraftInstallPromptStore.getState().sessions[id]?.backgrounded).toBe(
            false,
        );
    });

    it("keeps two backgrounded installs as separate capsules", () => {
        const store = useCraftInstallPromptStore.getState();
        const a = store.show({
            appId: "wordcraft",
            appName: "WordCraft",
            fileName: "a.docx",
        });
        store.setProgress(a, { installing: true, error: null });
        store.background(a);

        const b = store.show({
            appId: "deckcraft",
            appName: "DeckCraft",
            fileName: "b.pptx",
        });
        store.setProgress(b, { installing: true, error: null });
        store.background(b);

        const capsules = craftInstallCapsuleSessions(
            useCraftInstallPromptStore.getState().sessions,
        );
        expect(capsules.map((s) => s.id).sort()).toEqual([a, b].sort());
        expect(useCraftInstallPromptStore.getState().dialogId).toBeNull();
    });

    it("showing a second dialog auto-backgrounds an installing first", () => {
        const store = useCraftInstallPromptStore.getState();
        const a = store.show({
            appId: "wordcraft",
            appName: "WordCraft",
            fileName: "a.docx",
        });
        store.setProgress(a, { installing: true, error: null });
        const b = store.show({
            appId: "deckcraft",
            appName: "DeckCraft",
            fileName: "b.pptx",
        });
        const state = useCraftInstallPromptStore.getState();
        expect(state.dialogId).toBe(b);
        expect(state.sessions[a]?.backgrounded).toBe(true);
        expect(state.sessions[a]?.installing).toBe(true);
    });

    it("cancel while backgrounded aborts and clears that capsule only", () => {
        let abortedA = false;
        let abortedB = false;
        const store = useCraftInstallPromptStore.getState();
        const a = store.show({
            appId: "wordcraft",
            appName: "WordCraft",
            fileName: "a.docx",
        });
        store.bindAbort(a, () => {
            abortedA = true;
        });
        store.setProgress(a, { installing: true, error: null });
        store.background(a);

        const b = store.show({
            appId: "deckcraft",
            appName: "DeckCraft",
            fileName: "b.pptx",
        });
        store.bindAbort(b, () => {
            abortedB = true;
        });
        store.setProgress(b, { installing: true, error: null });
        store.background(b);

        store.reopen(a);
        store.cancel(a);
        expect(abortedA).toBe(true);
        expect(abortedB).toBe(false);
        const state = useCraftInstallPromptStore.getState();
        expect(state.sessions[a]).toBeUndefined();
        expect(state.sessions[b]?.installing).toBe(true);
    });
});
