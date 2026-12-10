/**
 * The card grid owns the row: entering it closes the file tabs.
 *
 * The grid is a view of ALL sessions; the file pane is ONE session's
 * workbench and squeezes the cards (the same reason the right panel folds).
 * Two halves are pinned here:
 *   - the store rule: `setChatGridOpen(true)` closes every clean tab and
 *     NEVER a dirty one (unsaved edits are not silently destroyed);
 *   - the layout wiring: AppLayout gates the file pane on `!chatGridOpen`,
 *     so a surviving dirty tab cannot break the grid either (source scan —
 *     same reasoning as `filePanelBorrow.test.ts`: jsdom computes no layout).
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { beforeEach, describe, expect, it } from "vitest";
import { useLayoutStore } from "./layoutStore";
import { useFileEditorStore, type OpenFile } from "./fileEditorStore";

const __dirname = dirname(fileURLToPath(import.meta.url));

function tab(id: string, dirty = false): OpenFile {
    return {
        id,
        agentId: "agent-1",
        workspaceId: "ws-1",
        relPath: `${id}.md`,
        fileName: `${id}.md`,
        content: "body",
        originalContent: "body",
        loading: false,
        saving: false,
        language: "markdown",
        dirty,
        mode: "preview",
        kind: "file",
    };
}

beforeEach(() => {
    useLayoutStore.setState({ chatGridOpen: false });
    useFileEditorStore.setState({ openFiles: [], activeFileId: null });
});

describe("entering the card grid closes the file tabs", () => {
    it("closes every clean tab, keeps the grid flag", () => {
        useFileEditorStore.setState({
            openFiles: [tab("a"), tab("b")],
            activeFileId: "a",
        });

        useLayoutStore.getState().setChatGridOpen(true);

        expect(useLayoutStore.getState().chatGridOpen).toBe(true);
        expect(useFileEditorStore.getState().openFiles).toEqual([]);
        expect(useFileEditorStore.getState().activeFileId).toBeNull();
    });

    it("never closes a dirty tab — unsaved edits survive the fold", () => {
        useFileEditorStore.setState({
            openFiles: [tab("clean"), tab("dirty", true)],
            activeFileId: "clean",
        });

        useLayoutStore.getState().setChatGridOpen(true);

        const left = useFileEditorStore.getState().openFiles;
        expect(left.map((f) => f.id)).toEqual(["dirty"]);
    });

    it("leaving the grid touches no tabs", () => {
        useFileEditorStore.setState({ openFiles: [tab("a")], activeFileId: "a" });

        useLayoutStore.getState().setChatGridOpen(false);

        expect(useFileEditorStore.getState().openFiles).toHaveLength(1);
    });
});

describe("AppLayout folds the file pane away for the grid", () => {
    it("gates the file pane render on !chatGridOpen", () => {
        const src = readFileSync(
            resolve(__dirname, "../components/layout/AppLayout.tsx"),
            "utf8",
        );
        // The pane block AND the right-edge peek (which exists only because
        // the file pane is the last column) must both stand down for the grid.
        expect(src).toContain("{hasOpenFiles && !chatGridOpen && (");
        expect(src).toMatch(
            /edgePeekEnabled =\s*currentView === "chat" &&\s*rightPanelCollapsed &&\s*!chatGridOpen &&/,
        );
    });
});
