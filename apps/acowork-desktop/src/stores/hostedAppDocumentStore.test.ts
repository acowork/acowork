import { beforeEach, describe, expect, it } from "vitest";
import { useHostedAppDocumentStore } from "./hostedAppDocumentStore";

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

describe("hostedAppDocumentStore dirty leave policy", () => {
    beforeEach(() => {
        resetStore();
    });

    it("without dirty API, always confirms quit (default remind)", () => {
        const s = useHostedAppDocumentStore.getState();
        expect(s.shouldConfirmLeave("wordcraft")).toBe(true);
        expect(s.requestQuit("wordcraft")).toBe("confirm");
    });

    it("without dirty API, confirms replace when another DOC is open", () => {
        const s = useHostedAppDocumentStore.getState();
        s.setDocument({
            appId: "wordcraft",
            key: "doc-1",
            name: "a.docx",
            bytes: new Uint8Array([1]),
            binding: { docId: "doc-1", fileName: "a.docx" },
        });
        expect(s.needsReplaceConfirm("wordcraft", "doc-2")).toBe(true);
        expect(s.needsReplaceConfirm("wordcraft", "doc-1")).toBe(false);
    });

    it("with dirty API clean, allows leave and replace", () => {
        const s = useHostedAppDocumentStore.getState();
        s.setDocument({
            appId: "wordcraft",
            key: "doc-1",
            name: "a.docx",
            bytes: new Uint8Array([1]),
            binding: { docId: "doc-1", fileName: "a.docx" },
        });
        s.setDirtyFromApp("wordcraft", false);
        expect(s.shouldConfirmLeave("wordcraft")).toBe(false);
        expect(s.needsReplaceConfirm("wordcraft", "doc-2")).toBe(false);
        expect(s.requestQuit("wordcraft")).toBe("ok");
    });

    it("with dirty API dirty, confirms leave even without DOC handoff", () => {
        const s = useHostedAppDocumentStore.getState();
        s.setDirtyFromApp("wordcraft", true);
        expect(s.shouldConfirmLeave("wordcraft")).toBe(true);
        expect(s.requestQuit("wordcraft")).toBe("confirm");
        expect(useHostedAppDocumentStore.getState().pendingQuitAppId).toBe("wordcraft");
    });

    it("markSaved clears dirty when API is present", () => {
        const s = useHostedAppDocumentStore.getState();
        s.setDirtyFromApp("wordcraft", true);
        s.markSaved("wordcraft");
        expect(useHostedAppDocumentStore.getState().shouldConfirmLeave("wordcraft")).toBe(false);
    });
});

describe("hostedAppDocumentStore auto-nav latch", () => {
    beforeEach(() => {
        resetStore();
    });

    it("markAutoNavDone / wasAutoNavDone round-trip", () => {
        const s = useHostedAppDocumentStore.getState();
        expect(s.wasAutoNavDone("wordcraft", "doc-1")).toBe(false);
        s.markAutoNavDone("wordcraft", "doc-1");
        expect(s.wasAutoNavDone("wordcraft", "doc-1")).toBe(true);
        expect(s.wasAutoNavDone("wordcraft", "doc-2")).toBe(false);
        expect(s.wasAutoNavDone("sheetcraft", "doc-1")).toBe(false);
    });

    it("clear(appId) does not wipe the auto-nav latch", () => {
        const s = useHostedAppDocumentStore.getState();
        s.setDocument({
            appId: "wordcraft",
            key: "doc-1",
            name: "a.docx",
            bytes: new Uint8Array([1]),
            binding: { docId: "doc-1", fileName: "a.docx" },
        });
        s.markAutoNavDone("wordcraft", "doc-1");
        s.clear("wordcraft");
        expect(useHostedAppDocumentStore.getState().byAppId.wordcraft).toBeUndefined();
        expect(useHostedAppDocumentStore.getState().wasAutoNavDone("wordcraft", "doc-1")).toBe(
            true,
        );
    });
});
