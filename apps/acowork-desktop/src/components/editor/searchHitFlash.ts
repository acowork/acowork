import type { editor } from "monaco-editor";

/**
 * Reusable editor middleware: transiently highlight the line a search hit
 * navigated to, so the jump is visible even when the caret itself is not.
 *
 * One decoration per editor at a time — a new flash replaces the previous
 * one (and its pending cleanup timer) instead of stacking, so repeated
 * search-result clicks cannot accumulate decorations. The visual fade is
 * CSS-driven (`.editor-search-hit-flash` in globals.css); the timer here
 * only removes the decoration after the animation has finished.
 */

/** Keep in sync with the animation duration in `.editor-search-hit-flash`. */
const FLASH_TTL_MS = 1600;

const FLASH_CLASS = "editor-search-hit-flash";

interface ActiveFlash {
    collection: editor.IEditorDecorationsCollection;
    timer: number;
}

const activeFlashes = new WeakMap<editor.IStandaloneCodeEditor, ActiveFlash>();

export function flashSearchHitLine(ed: editor.IStandaloneCodeEditor, line: number): void {
    const prev = activeFlashes.get(ed);
    if (prev) {
        window.clearTimeout(prev.timer);
        prev.collection.clear();
    }
    const collection = ed.createDecorationsCollection([
        { range: { startLineNumber: line, startColumn: 1, endLineNumber: line, endColumn: 1 }, options: { isWholeLine: true, className: FLASH_CLASS } },
    ]);
    const timer = window.setTimeout(() => {
        // The editor may have been disposed (tab closed) before this fires;
        // clearing a decoration collection on a disposed editor throws.
        try {
            collection.clear();
        } catch {
            /* editor gone — nothing to clean up */
        }
        activeFlashes.delete(ed);
    }, FLASH_TTL_MS);
    activeFlashes.set(ed, { collection, timer });
}
