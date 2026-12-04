/**
 * Auto-nav latch + Docs dismiss: remount must not steal view; Docs returns to folder.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useHostedAppDocumentStore } from "../../stores/hostedAppDocumentStore";

const h = vi.hoisted(() => ({
    openHostedAppGuarded: vi.fn(async () => {}),
    closeDoc: vi.fn(),
    blob: new Blob([new Uint8Array([1, 2, 3])], {
        type: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    }),
}));

vi.mock("../../lib/ensureAppUi", () => ({
    openHostedAppGuarded: h.openHostedAppGuarded,
}));
vi.mock("../../stores/doc/editorStore", () => ({
    useDocEditorStore: {
        getState: () => ({ closeDoc: h.closeDoc }),
    },
}));
vi.mock("../../i18n/useTranslation", () => ({
    useTranslation: () => ({
        t: (key: string, vars?: Record<string, string>) =>
            vars ? `${key}:${JSON.stringify(vars)}` : key,
    }),
}));
vi.mock("../../hooks/useWorkspaceFileBlob", () => ({
    useWorkspaceFileBlob: () => ({
        blob: h.blob,
        blobUrl: null,
        mime: null,
        loading: false,
        error: null,
        retry: vi.fn(),
    }),
}));

import { DocOpenInHostedApp } from "./DocOpenInHostedApp";

const APP = {
    id: "wordcraft",
    name: "WordCraft",
    enabled: true,
    canvas_kind: "visual" as const,
    canvas_extensions: ["docx"],
    nav_label: "WordCraft",
};

const ENTRY = {
    docId: "doc-7",
    path: "研发/季度报告.docx",
    name: "季度报告",
    ext: "docx",
};

function resetStore() {
    const s = useHostedAppDocumentStore.getState();
    for (const id of Object.keys(s.byAppId)) s.clear(id);
    useHostedAppDocumentStore.setState({
        byAppId: {},
        dirtyByAppId: {},
        dirtyApiByAppId: {},
        autoNavDoneKeys: {},
        pendingQuitAppId: null,
    });
}

beforeEach(() => {
    resetStore();
    h.openHostedAppGuarded.mockClear();
    h.openHostedAppGuarded.mockResolvedValue(undefined);
    h.closeDoc.mockClear();
});

describe("DocOpenInHostedApp auto-nav latch", () => {
    it("auto-opens once on first mount", async () => {
        render(<DocOpenInHostedApp app={APP} entry={ENTRY} />);
        await waitFor(() => {
            expect(h.openHostedAppGuarded).toHaveBeenCalledTimes(1);
        });
        expect(useHostedAppDocumentStore.getState().wasAutoNavDone("wordcraft", "doc-7")).toBe(
            true,
        );
        expect(useHostedAppDocumentStore.getState().byAppId.wordcraft?.key).toBe("doc-7");
        expect(await screen.findByText(/doc\.openedInHostedApp/)).toBeTruthy();
        expect(h.closeDoc).not.toHaveBeenCalled();
    });

    it("remount after latch does not call openHostedAppGuarded again", async () => {
        useHostedAppDocumentStore.getState().markAutoNavDone("wordcraft", "doc-7");
        useHostedAppDocumentStore.getState().setDocument({
            appId: "wordcraft",
            key: "doc-7",
            name: "季度报告.docx",
            bytes: new Uint8Array([1, 2, 3]),
            binding: { docId: "doc-7", fileName: "季度报告.docx" },
        });

        render(<DocOpenInHostedApp app={APP} entry={ENTRY} />);
        expect(await screen.findByText(/doc\.openedInHostedApp/)).toBeTruthy();
        await act(async () => {
            await Promise.resolve();
        });
        expect(h.openHostedAppGuarded).not.toHaveBeenCalled();
    });

    it("after quit clear, remount stays on Docs; Show re-handoffs", async () => {
        useHostedAppDocumentStore.getState().markAutoNavDone("wordcraft", "doc-7");
        useHostedAppDocumentStore.getState().clear("wordcraft");

        render(<DocOpenInHostedApp app={APP} entry={ENTRY} />);
        expect(await screen.findByText(/doc\.openedInHostedApp/)).toBeTruthy();
        await act(async () => {
            await Promise.resolve();
        });
        expect(h.openHostedAppGuarded).not.toHaveBeenCalled();

        fireEvent.click(screen.getByRole("button", { name: /doc\.showHostedApp/ }));
        await waitFor(() => {
            expect(h.openHostedAppGuarded).toHaveBeenCalledTimes(1);
        });
        expect(useHostedAppDocumentStore.getState().byAppId.wordcraft?.key).toBe("doc-7");
        expect(useHostedAppDocumentStore.getState().getBytes("wordcraft")).not.toBeNull();
    });

    it("Show focuses app without re-setDocument when handoff is still present", async () => {
        useHostedAppDocumentStore.getState().markAutoNavDone("wordcraft", "doc-7");
        useHostedAppDocumentStore.getState().setDocument({
            appId: "wordcraft",
            key: "doc-7",
            name: "季度报告.docx",
            bytes: new Uint8Array([9]),
            binding: { docId: "doc-7", fileName: "季度报告.docx" },
        });
        const seqBefore = useHostedAppDocumentStore.getState().byAppId.wordcraft!.seq;

        render(<DocOpenInHostedApp app={APP} entry={ENTRY} />);
        fireEvent.click(await screen.findByRole("button", { name: /doc\.showHostedApp/ }));
        await waitFor(() => {
            expect(h.openHostedAppGuarded).toHaveBeenCalledTimes(1);
        });
        expect(useHostedAppDocumentStore.getState().byAppId.wordcraft!.seq).toBe(seqBefore);
    });
});

describe("DocOpenInHostedApp dismissDocSelection (Docs folder)", () => {
    it("closes the Docs selection before switching view and hides the placeholder", async () => {
        render(<DocOpenInHostedApp app={APP} entry={ENTRY} dismissDocSelection />);
        await waitFor(() => {
            expect(h.closeDoc).toHaveBeenCalled();
            expect(h.openHostedAppGuarded).toHaveBeenCalledTimes(1);
        });
        expect(screen.queryByText(/doc\.openedInHostedApp/)).toBeNull();
        expect(screen.queryByRole("button", { name: /doc\.showHostedApp/ })).toBeNull();
    });

    it("re-click of a latched doc still focuses the app (same docId)", async () => {
        // Same file opened earlier this session — latch set, handoff still live.
        useHostedAppDocumentStore.getState().markAutoNavDone("wordcraft", "doc-7");
        useHostedAppDocumentStore.getState().setDocument({
            appId: "wordcraft",
            key: "doc-7",
            name: "季度报告.docx",
            bytes: new Uint8Array([1, 2, 3]),
            binding: { docId: "doc-7", fileName: "季度报告.docx" },
        });
        const seqBefore = useHostedAppDocumentStore.getState().byAppId.wordcraft!.seq;

        render(<DocOpenInHostedApp app={APP} entry={ENTRY} dismissDocSelection />);
        await waitFor(() => {
            expect(h.openHostedAppGuarded).toHaveBeenCalledTimes(1);
            expect(h.closeDoc).toHaveBeenCalled();
        });
        // Focus only — do not re-push bytes / bump seq.
        expect(useHostedAppDocumentStore.getState().byAppId.wordcraft!.seq).toBe(seqBefore);
        expect(screen.queryByText(/doc\.openedInHostedApp/)).toBeNull();
    });

    it("re-click after quit re-handoffs the same latched doc", async () => {
        useHostedAppDocumentStore.getState().markAutoNavDone("wordcraft", "doc-7");
        useHostedAppDocumentStore.getState().clear("wordcraft");

        render(<DocOpenInHostedApp app={APP} entry={ENTRY} dismissDocSelection />);
        await waitFor(() => {
            expect(h.openHostedAppGuarded).toHaveBeenCalledTimes(1);
        });
        expect(useHostedAppDocumentStore.getState().byAppId.wordcraft?.key).toBe("doc-7");
        expect(h.closeDoc).toHaveBeenCalled();
    });
});
