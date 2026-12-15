/**
 * One xterm instance bound to one node's shell (ADR-130 §7.3).
 *
 * The pane owns *rendering and keys*, nothing else: bytes come from
 * `subscribeShellOutput` and keys go to `writeShellInput`, so a terminal
 * flooded by `yes` re-renders nothing in React — the only state here is the
 * mount/unmount of the emulator itself.
 *
 * `scrollback: 5000` is a hard requirement (ADR-130 §5.6/M6): the shell can
 * outlive the user's attention, and an unbounded scrollback quietly turns a
 * `while true` into an OOM. It is asserted by source scan in the test file.
 *
 * Keyboard policy (ADR-130 §7.3): `Ctrl+C` copies when there is a selection
 * and sends `0x03` (SIGINT) when there is not. `Ctrl+V` is taken over and
 * pasted once, through `term.paste()` — see the handler below for why leaving
 * it to xterm is not an option. Everything else is left to xterm, so the
 * shell's own line editor keeps working.
 */

import { useEffect, useRef } from "react";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import {
  resizeShell,
  subscribeShellOutput,
  useShellStore,
  writeShellInput,
} from "../../stores/shellStore";
import { markTerminalPaneMounted, markTerminalPaneUnmounted } from "../../lib/shellPanes";
import {
  beginShellPaneInstance,
  disposeShellPaneInstance,
  noteShellPaneBytes,
} from "../../lib/shellDiagnostics";
import { log } from "../../lib/logger";

interface TerminalPaneProps {
  nodeId: string;
  /** Re-mounts the emulator on reconnect so a fresh PTY starts on a clean screen. */
  sessionKey: string;
}

const encoder = new TextEncoder();

function themeFor(colorScheme: "dark" | "light") {
  return colorScheme === "dark"
    ? {
        background: "#1b1b1f",
        foreground: "#e4e4e7",
        cursor: "#e4e4e7",
        selectionBackground: "#3f3f46",
      }
    : {
        background: "#ffffff",
        foreground: "#27272a",
        cursor: "#27272a",
        selectionBackground: "#d4d4d8",
      };
}

export function TerminalPane({ nodeId, sessionKey }: TerminalPaneProps) {
  const hostRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    markTerminalPaneMounted(nodeId);
    /**
     * This emulator's own ledger. A remount (a reconnect, or a tab re-key)
     * creates a *second* instance while the first is still subscribed, so
     * "which xterm did the prompt go to" is a per-instance question — see
     * `lib/shellDiagnostics`.
     */
    const instance = beginShellPaneInstance(nodeId);

    const mountedAt = performance.now();
    /**
     * The geometry timeline. An xterm whose host has no box paints nothing —
     * its whole grid is derived from the container — and an idle prompt sends
     * no further bytes to trigger a repaint, so "sizeless at mount" is the
     * one failure a user experiences as "it never loads" while the node has
     * already drawn its prompt. These four numbers say whether that happened,
     * whether it recovered, and how long the screen was blank.
     */
    const geometry = {
      nodeId,
      mountW: host.clientWidth,
      mountH: host.clientHeight,
      fitErrors: 0,
      /** First successful fit: the moment the terminal could actually paint. */
      firstFit: null as null | { cols: number; rows: number; afterMs: number },
      /** Bytes the node had already sent while nothing could be drawn. */
      bytesBeforeFit: 0,
      /** The grid xterm chose at `open()`, before any fit. A sizeless host
       *  makes it fall back to its own 80x24 default — which is also the
       *  handshake seed, so this is what decouples the two. */
      openedWith: { cols: 0, rows: 0 },
      reported: false,
    };
    const sizelessAtMount = geometry.mountW === 0 || geometry.mountH === 0;

    const emitGeometry = (why: string) => {
      if (geometry.reported) return;
      geometry.reported = true;
      const payload = {
        why,
        nodeId,
        // Which of the attempt's emulators this line is about: an attempt that
        // remounted has one line per instance, and the bytes say which of them
        // was actually on screen when the prompt arrived.
        paneId: instance.paneId,
        attempt: instance.attemptId,
        received: instance.received,
        disposed: instance.disposed,
        mountW: geometry.mountW,
        mountH: geometry.mountH,
        // 0 = the container had no box when the emulator was opened; the
        // screen cannot be painted until a fit succeeds.
        fitErrors: geometry.fitErrors,
        firstFit: geometry.firstFit,
        bytesBeforeFit: geometry.bytesBeforeFit,
        openedWith: geometry.openedWith,
        sessionStatus: useShellStore.getState().sessions[nodeId]?.status ?? null,
        visibility: document.visibilityState,
      };
      // This line reports one pane's own facts only. The cross-pane judgement
      // ("the disposed emulator took the prompt and the live one got nothing")
      // needs to see every instance, so it lives in `lib/shellDiagnostics`.
      const anomalous =
        sizelessAtMount || geometry.fitErrors > 0 || geometry.firstFit === null;
      if (anomalous) log.warn("[shell] terminal geometry", payload);
      else log.debug("[shell] terminal geometry", payload);
    };

    const term = new Terminal({
      // ADR-130 §5.6: bounded, always.
      scrollback: 5000,
      cursorBlink: true,
      fontSize: 12,
      fontFamily:
        'ui-monospace, SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace',
      theme: themeFor(
        document.documentElement.classList.contains("dark") ? "dark" : "light",
      ),
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(host);
    geometry.openedWith = { cols: term.cols, rows: term.rows };

    // Input bindings before any byte can reach the emulator — see below.
    const dataSub = term.onData((data) => writeShellInput(nodeId, encoder.encode(data)));
    const binarySub = term.onBinary((data) => {
      const bytes = new Uint8Array(data.length);
      for (let i = 0; i < data.length; i += 1) bytes[i] = data.charCodeAt(i) & 0xff;
      writeShellInput(nodeId, bytes);
    });

    // Fit is expensive (font metrics + a full reflow) and `ResizeObserver`
    // fires on every layout tick, so a window drag would otherwise fit *and*
    // resize the PTY dozens of times per second. Coalesce to one per frame.
    let frame = 0;
    const runSync = () => {
      frame = 0;
      try {
        fit.fit();
      } catch (err) {
        // Host not laid out yet (window minimized, tab still hidden, or the
        // pane's own first commit before its parent sized the slot). Counted
        // rather than swallowed: this used to be a silent `return`, which is
        // why a blank terminal left no trace anywhere.
        geometry.fitErrors += 1;
        if (geometry.fitErrors === 1) {
          log.warn("[shell] fit() failed — the terminal host has no box yet", {
            nodeId,
            w: host.clientWidth,
            h: host.clientHeight,
            error: err instanceof Error ? err.message : String(err),
          });
        }
        return;
      }
      if (geometry.firstFit === null) {
        geometry.firstFit = {
          cols: term.cols,
          rows: term.rows,
          afterMs: Math.round(performance.now() - mountedAt),
        };
        // Recovery after a sizeless mount is worth a line of its own: it dates
        // the blank screen. A clean first fit stays in the summary.
        if (sizelessAtMount) {
          log.warn("[shell] terminal became measurable after a sizeless mount", {
            nodeId,
            afterMs: geometry.firstFit.afterMs,
            cols: term.cols,
            rows: term.rows,
            bytesAlreadyWritten: geometry.bytesBeforeFit,
          });
        }
      }
      resizeShell(nodeId, term.cols, term.rows);
      // Reflow after a resize can leave the viewport scrolled up mid-buffer;
      // a shell is a "tail" surface, so stay pinned to the prompt unless the
      // user deliberately scrolled back (that is `viewportY < baseY`).
      const buffer = term.buffer.active;
      if (buffer.viewportY >= buffer.baseY) term.scrollToBottom();
    };
    const syncSize = () => {
      if (frame) return;
      frame = requestAnimationFrame(runSync);
    };
    runSync();

    // Ctrl+C: copy when there is a selection, SIGINT when there is not.
    //
    // Ctrl+V is handled here, and it must be. Left alone, xterm treats it as an
    // ordinary chord (`keyCode - 64`) and sends 0x16 to the PTY *before* the
    // browser's paste: on a bash node that is readline's quoted-insert, which
    // echoed `^V` and ate the text, so Ctrl+V looked dead on every Linux node.
    // It only seemed to work on a Windows node because PSReadLine binds ^V to
    // Paste and pasted the far-end clipboard itself.
    //
    // Pastes go through `term.paste()` — xterm's own pipeline, so bracketed
    // paste wrapping and `\r?\n -> \r` normalisation are kept (a raw-mode
    // password prompt needs the `\r`). `preventDefault()` is what makes the
    // delivery exactly one: it kills the native `paste` event that xterm's DOM
    // listener would turn into a second delivery (`TOKENTOKEN`, ADR-130 §7.3)
    // together with the 0x16.
    //
    // ponytail: a refused clipboard read pastes nothing — the same as before
    // this branch existed. Re-reading through the Tauri clipboard command is
    // the upgrade path if a host ever denies `navigator.clipboard.readText`.
    term.attachCustomKeyEventHandler((event) => {
      if (event.type !== "keydown") return true;
      const ctrl = event.ctrlKey && !event.altKey && !event.metaKey;
      if (!ctrl) return true;
      const key = event.key.toLowerCase();
      if (key === "c" && term.hasSelection()) {
        void navigator.clipboard?.writeText(term.getSelection());
        term.clearSelection();
        return false; // copy, do not interrupt the foreground job
      }
      if (key === "v") {
        event.preventDefault();
        void Promise.resolve(navigator.clipboard?.readText?.())
          .then((text) => {
            if (text) term.paste(text);
          })
          .catch((e) => log.warn("[shell] clipboard read refused", { nodeId, e: String(e) }));
        return false; // no 0x16, no second paste
      }
      return true;
    });

    // Output last: subscribing replays whatever the node sent before this pane
    // existed, and the first thing a Windows PTY sends is a DSR (`ESC[6n`) —
    // ConPTY paints nothing until it is answered, and xterm answers it through
    // `onData`. Wiring the input bindings first is what keeps that reply from
    // being generated into nothing (a blinking cursor and no prompt).
    const unsubscribe = subscribeShellOutput(nodeId, (bytes) => {
      // Bytes that land while the grid has no measured size are the ones the
      // user never sees: they are written, then no further output repaints.
      if (geometry.firstFit === null) geometry.bytesBeforeFit += bytes.byteLength;
      // Counted per instance, not per node: bytes handed to a sibling xterm
      // that is about to be disposed are on screen nowhere.
      noteShellPaneBytes(instance, bytes.byteLength);
      term.write(bytes);
    });

    const observer = new ResizeObserver(() => syncSize());
    observer.observe(host);
    term.focus();

    // Report once the pane has had time to settle (a healthy one fits on the
    // first frame, so this is a ceiling, not a race with the summary).
    const reportTimer = setTimeout(() => emitGeometry("settled"), 3_000);

    return () => {
      clearTimeout(reportTimer);
      disposeShellPaneInstance(instance);
      emitGeometry("unmounted");
      markTerminalPaneUnmounted(nodeId);
      if (frame) cancelAnimationFrame(frame);
      observer.disconnect();
      unsubscribe();
      dataSub.dispose();
      binarySub.dispose();
      term.dispose();
    };
  }, [nodeId, sessionKey]);

  return <div ref={hostRef} className="h-full w-full overflow-hidden px-2 py-1" />;
}