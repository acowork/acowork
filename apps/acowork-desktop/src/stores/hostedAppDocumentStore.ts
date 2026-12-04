/**
 * Single-document handoff into the left-nav hosted canvas (DOC → app).
 *
 * Dirty policy:
 * - If the app speaks `*:dirty` (Craft host protocol), trust that flag.
 * - If it never has, treat an open document as needing a confirm on replace/quit
 *   (conservative default — no title-text scraping).
 */
import { create } from "zustand";
import type { DocAppBinding } from "../lib/docAppSave";

export interface HostedAppDocumentMeta {
    appId: string;
    /** Stable identity for replace detection (docId, or workspace path). */
    key: string;
    name: string;
    binding: DocAppBinding | null;
    seq: number;
}

const bytesByApp = new Map<string, Uint8Array>();

/** Session latch key: one auto-nav per app+doc, survives quit/clear. */
export function autoNavKey(appId: string, key: string): string {
    return `${appId}:${key}`;
}

interface HostedAppDocumentState {
    byAppId: Record<string, HostedAppDocumentMeta>;
    dirtyByAppId: Record<string, boolean>;
    /** True once the app has sent at least one `dirty` bridge message. */
    dirtyApiByAppId: Record<string, boolean>;
    /**
     * Docs → app auto-nav already done for this identity this session.
     * Survives `clear(appId)` so remounting Docs after quit does not relaunch.
     */
    autoNavDoneKeys: Record<string, true>;
    pendingQuitAppId: string | null;
    getBytes: (appId: string) => Uint8Array | null;
    /** Whether quit/replace should ask — API dirty, or conservative no-API. */
    shouldConfirmLeave: (appId: string) => boolean;
    needsReplaceConfirm: (appId: string, key: string) => boolean;
    wasAutoNavDone: (appId: string, key: string) => boolean;
    markAutoNavDone: (appId: string, key: string) => void;
    setDirtyFromApp: (appId: string, dirty: boolean) => void;
    markSaved: (appId: string) => void;
    setDocument: (input: {
        appId: string;
        key: string;
        name: string;
        bytes: Uint8Array;
        binding: DocAppBinding | null;
    }) => void;
    clear: (appId: string) => void;
    requestQuit: (appId: string) => "ok" | "confirm";
    confirmQuit: () => string | null;
    cancelQuit: () => void;
}

let seq = 0;

export const useHostedAppDocumentStore = create<HostedAppDocumentState>((set, get) => ({
    byAppId: {},
    dirtyByAppId: {},
    dirtyApiByAppId: {},
    autoNavDoneKeys: {},
    pendingQuitAppId: null,

    getBytes: (appId) => bytesByApp.get(appId) ?? null,

    shouldConfirmLeave: (appId) => {
        // Prefer the app's own dirty flag when it speaks `*:dirty`.
        if (get().dirtyApiByAppId[appId]) {
            return get().dirtyByAppId[appId] === true;
        }
        // No dirty API observed (old woven bridge, or non-Craft app) — default
        // remind on quit. Replace still requires an open handoff (below).
        return true;
    },

    needsReplaceConfirm: (appId, key) => {
        const cur = get().byAppId[appId];
        if (!cur || cur.key === key) return false;
        if (get().dirtyApiByAppId[appId]) {
            return get().dirtyByAppId[appId] === true;
        }
        // No dirty API — always ask before overwriting another document.
        return true;
    },

    wasAutoNavDone: (appId, key) =>
        get().autoNavDoneKeys[autoNavKey(appId, key)] === true,

    markAutoNavDone: (appId, key) => {
        const id = autoNavKey(appId, key);
        if (get().autoNavDoneKeys[id]) return;
        set({
            autoNavDoneKeys: { ...get().autoNavDoneKeys, [id]: true },
        });
    },

    setDirtyFromApp: (appId, dirty) => {
        set({
            dirtyApiByAppId: { ...get().dirtyApiByAppId, [appId]: true },
            dirtyByAppId: { ...get().dirtyByAppId, [appId]: dirty },
        });
    },

    markSaved: (appId) => {
        set({
            dirtyByAppId: { ...get().dirtyByAppId, [appId]: false },
        });
    },

    setDocument: ({ appId, key, name, bytes, binding }) => {
        bytesByApp.set(appId, bytes);
        seq += 1;
        set({
            byAppId: {
                ...get().byAppId,
                [appId]: { appId, key, name, binding, seq },
            },
            // Fresh open starts clean until the app reports dirty (or conservative
            // leave still warns if the app has no dirty API).
            dirtyByAppId: { ...get().dirtyByAppId, [appId]: false },
        });
    },

    clear: (appId) => {
        bytesByApp.delete(appId);
        const byAppId = { ...get().byAppId };
        delete byAppId[appId];
        const dirtyByAppId = { ...get().dirtyByAppId };
        delete dirtyByAppId[appId];
        const dirtyApiByAppId = { ...get().dirtyApiByAppId };
        delete dirtyApiByAppId[appId];
        // Keep autoNavDoneKeys — quit must not allow Docs remount to relaunch.
        set({
            byAppId,
            dirtyByAppId,
            dirtyApiByAppId,
            pendingQuitAppId:
                get().pendingQuitAppId === appId ? null : get().pendingQuitAppId,
        });
    },

    requestQuit: (appId) => {
        if (!get().shouldConfirmLeave(appId)) return "ok";
        set({ pendingQuitAppId: appId });
        return "confirm";
    },

    confirmQuit: () => {
        const id = get().pendingQuitAppId;
        set({ pendingQuitAppId: null });
        return id;
    },

    cancelQuit: () => set({ pendingQuitAppId: null }),
}));
