// SPDX-License-Identifier: Apache-2.0
// Copyright the ACowork project contributors.
//
// Promise-based confirm host for `ensureCraftThenOpen`. Multiple Office opens
// can each own a session: one dialog at a time (`dialogId`), and every
// backgrounded session keeps its own title-bar capsule.

import { create } from "zustand";
import type { InstallJobDto } from "../lib/apps-api";

export interface CraftInstallPromptInfo {
    appId: string;
    appName: string;
    /** Office file that triggered a craft host install; unused for `purpose: "ui"`. */
    fileName: string;
    /**
     * `craft` (default) = install the host app to open a file.
     * `ui` = ADR-127 install the local interface cache (service already on host).
     */
    purpose?: "craft" | "ui";
    /**
     * For `purpose: "ui"`: whether the gallery catalog has a downloadable
     * package for this app. Local-only installs must not show a gallery button.
     */
    galleryPackageAvailable?: boolean;
}

/** Live install-job snapshot for the progress bar (null before start / after). */
export type CraftInstallJobProgress = Pick<
    InstallJobDto,
    "phase" | "received_bytes" | "total_bytes"
> | null;

/** ADR-127 UI install: gallery URL vs local `.app` picker. */
export type UiInstallSource = "gallery" | "local";

export interface CraftInstallSession {
    id: string;
    info: CraftInstallPromptInfo;
    /** True while the dialog is hidden and a capsule should show. */
    backgrounded: boolean;
    installing: boolean;
    error: string | null;
    job: CraftInstallJobProgress;
    /** Set when the user picks gallery vs local on a `purpose: "ui"` dialog. */
    uiSource: UiInstallSource | null;
    _resolve: ((accepted: boolean) => void) | null;
    _abortInstall: (() => void) | null;
}

interface CraftInstallPromptState {
    sessions: Record<string, CraftInstallSession>;
    /** Session whose dialog is on screen, or null. */
    dialogId: string | null;
    /**
     * Create a session and show its dialog. Returns the session id.
     * An already-open dialog that is installing is auto-backgrounded; a
     * confirm-only dialog is cancelled.
     */
    show: (info: CraftInstallPromptInfo) => string;
    waitDecision: (id: string) => Promise<boolean>;
    /**
     * Accept the confirm. For `purpose: "ui"`, pass `uiSource` (`gallery` /
     * `local`); craft host install ignores it.
     */
    accept: (id?: string, uiSource?: UiInstallSource) => void;
    background: (id?: string) => void;
    reopen: (id: string) => void;
    cancel: (id?: string) => void;
    setProgress: (
        id: string,
        next: { installing: boolean; error: string | null; job?: CraftInstallJobProgress },
    ) => void;
    setJob: (id: string, job: CraftInstallJobProgress) => void;
    bindAbort: (id: string, abort: (() => void) | null) => void;
    dismiss: (id: string) => void;
    /** Test helper — wipe every session. */
    dismissAll: () => void;
}

let seq = 0;
function nextId(): string {
    seq += 1;
    return `craft-install-${seq}`;
}

function patchSession(
    sessions: Record<string, CraftInstallSession>,
    id: string,
    patch: Partial<CraftInstallSession>,
): Record<string, CraftInstallSession> {
    const cur = sessions[id];
    if (!cur) return sessions;
    return { ...sessions, [id]: { ...cur, ...patch } };
}

function removeSession(
    sessions: Record<string, CraftInstallSession>,
    id: string,
): Record<string, CraftInstallSession> {
    if (!sessions[id]) return sessions;
    const next = { ...sessions };
    delete next[id];
    return next;
}

export const useCraftInstallPromptStore = create<CraftInstallPromptState>((set, get) => ({
    sessions: {},
    dialogId: null,

    show: (info) => {
        const id = nextId();
        const { dialogId, sessions } = get();
        let nextSessions = { ...sessions };

        // Displace whatever dialog is up — keep installs as capsules.
        if (dialogId && nextSessions[dialogId]) {
            const prev = nextSessions[dialogId];
            if (prev.installing || prev.error) {
                nextSessions = patchSession(nextSessions, dialogId, {
                    backgrounded: true,
                });
            } else {
                if (prev._resolve) prev._resolve(false);
                nextSessions = removeSession(nextSessions, dialogId);
            }
        }

        nextSessions[id] = {
            id,
            info,
            backgrounded: false,
            installing: false,
            error: null,
            job: null,
            uiSource: null,
            _resolve: null,
            _abortInstall: null,
        };
        set({ sessions: nextSessions, dialogId: id });
        return id;
    },

    waitDecision: (id) => {
        const session = get().sessions[id];
        if (!session) return Promise.resolve(false);
        if (session._resolve) session._resolve(false);
        return new Promise<boolean>((resolve) => {
            set({
                sessions: patchSession(get().sessions, id, { _resolve: resolve }),
            });
        });
    },

    accept: (id, uiSource) => {
        const dialogId = id ?? get().dialogId;
        if (!dialogId) return;
        const session = get().sessions[dialogId];
        if (!session || session.installing || !session._resolve) return;
        // Dialog must be the focused one (not a backgrounded capsule).
        if (get().dialogId !== dialogId) return;
        const resolve = session._resolve;
        set({
            sessions: patchSession(get().sessions, dialogId, {
                _resolve: null,
                uiSource:
                    session.info.purpose === "ui"
                        ? (uiSource ?? session.uiSource ?? "gallery")
                        : null,
            }),
        });
        resolve(true);
    },

    background: (id) => {
        const dialogId = id ?? get().dialogId;
        if (!dialogId) return;
        const session = get().sessions[dialogId];
        if (!session) return;
        if (get().dialogId !== dialogId) return;

        // Confirm phase (no error yet): accept + hide so the download starts
        // under a capsule. Mark installing immediately so the capsule appears
        // before listApps / gallery resolve finishes.
        // UI-purpose idle has two sources — do not auto-accept without a pick;
        // Background is only for an in-flight / failed ui install.
        if (
            session._resolve &&
            !session.installing &&
            !session.error &&
            session.info.purpose !== "ui"
        ) {
            const resolve = session._resolve;
            set({
                sessions: patchSession(get().sessions, dialogId, {
                    _resolve: null,
                    backgrounded: true,
                    installing: true,
                    error: null,
                    job: null,
                }),
                dialogId: null,
            });
            resolve(true);
            return;
        }

        // Installing or failed: just tuck the dialog away (do NOT retry).
        set({
            sessions: patchSession(get().sessions, dialogId, { backgrounded: true }),
            dialogId: null,
        });
    },

    reopen: (id) => {
        const session = get().sessions[id];
        if (!session) return;
        const { dialogId, sessions } = get();
        let nextSessions = { ...sessions };

        // Auto-background the dialog currently in front, if any.
        if (dialogId && dialogId !== id && nextSessions[dialogId]) {
            const prev = nextSessions[dialogId];
            if (prev.installing || prev.error) {
                nextSessions = patchSession(nextSessions, dialogId, {
                    backgrounded: true,
                });
            } else if (prev._resolve) {
                prev._resolve(false);
                nextSessions = removeSession(nextSessions, dialogId);
            } else {
                nextSessions = removeSession(nextSessions, dialogId);
            }
        }

        nextSessions = patchSession(nextSessions, id, { backgrounded: false });
        set({ sessions: nextSessions, dialogId: id });
    },

    cancel: (id) => {
        const targetId = id ?? get().dialogId;
        if (!targetId) return;
        const session = get().sessions[targetId];
        if (!session) return;

        if (session.installing) {
            session._abortInstall?.();
        } else if (session._resolve) {
            session._resolve(false);
        }

        const nextSessions = removeSession(get().sessions, targetId);
        set({
            sessions: nextSessions,
            dialogId: get().dialogId === targetId ? null : get().dialogId,
        });
    },

    setProgress: (id, next) => {
        if (!get().sessions[id]) return;
        set({
            sessions: patchSession(get().sessions, id, {
                installing: next.installing,
                error: next.error,
                ...(next.job !== undefined
                    ? { job: next.job }
                    : !next.installing
                      ? { job: null }
                      : {}),
            }),
        });
    },

    setJob: (id, job) => {
        if (!get().sessions[id]) return;
        set({ sessions: patchSession(get().sessions, id, { job }) });
    },

    bindAbort: (id, abort) => {
        if (!get().sessions[id]) return;
        set({
            sessions: patchSession(get().sessions, id, { _abortInstall: abort }),
        });
    },

    dismiss: (id) => {
        const session = get().sessions[id];
        if (!session) return;
        // Don't abort — dismiss is success / cleanup after the wait settled.
        const nextSessions = removeSession(get().sessions, id);
        set({
            sessions: nextSessions,
            dialogId: get().dialogId === id ? null : get().dialogId,
        });
    },

    dismissAll: () => {
        for (const s of Object.values(get().sessions)) {
            if (s.installing) s._abortInstall?.();
            else if (s._resolve) s._resolve(false);
        }
        set({ sessions: {}, dialogId: null });
    },
}));

/** Sessions that should render a title-bar capsule. */
export function craftInstallCapsuleSessions(
    sessions: Record<string, CraftInstallSession>,
): CraftInstallSession[] {
    return Object.values(sessions).filter(
        (s) => s.backgrounded && (s.installing || !!s.error),
    );
}
