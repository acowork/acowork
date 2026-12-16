/**
 * Transient highlight for a TipTap / ProseMirror search-hit jump.
 * Parity with Monaco's `flashSearchHitLine` (workspace content search).
 */

const FLASH_TTL_MS = 1600;
const FLASH_CLASS = "doc-search-hit-flash";

interface ActiveFlash {
  marks: HTMLElement[];
  timer: number;
}

const activeFlashes = new WeakMap<object, ActiveFlash>();

/**
 * Scroll the editor to the markdown line (1-based) and flash that block.
 *
 * TipTap stores a rich doc, not raw markdown lines — we locate by matching
 * the hit line text (preferred) or by walking text with newline counts.
 */
export function flashDocSearchHit(
  editor: {
    state: { doc: { textContent: string; descendants: (f: (node: { isText?: boolean; text?: string; isBlock?: boolean }, pos: number) => boolean | void) => void } };
    view: { dom: HTMLElement; coordsAtPos: (pos: number) => { top: number; left: number }; dispatch: (tr: unknown) => void };
    commands: { setTextSelection: (pos: number) => boolean; scrollIntoView: () => boolean };
    chain: () => { focus: () => { setTextSelection: (pos: number) => { scrollIntoView: () => { run: () => boolean } } } };
  },
  opts: { line?: number; matchText?: string },
): void {
  const pos = findHitPos(editor, opts);
  if (pos == null) return;

  try {
    editor.chain().focus().setTextSelection(pos).scrollIntoView().run();
  } catch {
    /* editor may be mid-teardown */
    return;
  }

  // Prefer a DOM flash on the nearest block element so the jump is visible
  // even when the caret itself is hard to spot.
  window.requestAnimationFrame(() => {
    try {
      const coords = editor.view.coordsAtPos(pos);
      const el = document.elementFromPoint(coords.left + 2, coords.top + 2);
      const block = el?.closest?.("p, li, h1, h2, h3, h4, h5, h6, pre, blockquote") as HTMLElement | null;
      if (!block) return;
      const prev = activeFlashes.get(editor);
      if (prev) {
        window.clearTimeout(prev.timer);
        for (const m of prev.marks) m.classList.remove(FLASH_CLASS);
      }
      block.classList.add(FLASH_CLASS);
      const timer = window.setTimeout(() => {
        block.classList.remove(FLASH_CLASS);
        activeFlashes.delete(editor);
      }, FLASH_TTL_MS);
      activeFlashes.set(editor, { marks: [block], timer });
    } catch {
      /* ignore */
    }
  });
}

function findHitPos(
  editor: {
    state: {
      doc: {
        textContent: string;
        descendants: (
          f: (node: { isText?: boolean; text?: string; isBlock?: boolean }, pos: number) => boolean | void,
        ) => void;
      };
    };
  },
  opts: { line?: number; matchText?: string },
): number | null {
  const needle = opts.matchText?.trim();
  if (needle) {
    const full = editor.state.doc.textContent;
    const idx = full.indexOf(needle);
    if (idx >= 0) {
      return textOffsetToPos(editor, idx);
    }
  }
  if (opts.line != null && opts.line > 0) {
    // Walk text accumulating newlines — approximate markdown line mapping.
    let line = 1;
    let found: number | null = null;
    editor.state.doc.descendants((node, pos) => {
      if (found != null) return false;
      if (node.isText && node.text) {
        for (let i = 0; i < node.text.length; i++) {
          if (line === opts.line) {
            found = pos + i;
            return false;
          }
          if (node.text[i] === "\n") line += 1;
        }
      } else if (node.isBlock && pos > 0) {
        // Block boundaries often correspond to markdown line breaks.
        if (line === opts.line) {
          found = pos;
          return false;
        }
        line += 1;
      }
    });
    return found;
  }
  return null;
}

function textOffsetToPos(
  editor: {
    state: {
      doc: {
        descendants: (
          f: (node: { isText?: boolean; text?: string }, pos: number) => boolean | void,
        ) => void;
      };
    };
  },
  target: number,
): number | null {
  let seen = 0;
  let result: number | null = null;
  editor.state.doc.descendants((node, pos) => {
    if (result != null) return false;
    if (!node.isText || !node.text) return;
    const next = seen + node.text.length;
    if (target < next) {
      result = pos + (target - seen);
      return false;
    }
    seen = next;
  });
  return result;
}
