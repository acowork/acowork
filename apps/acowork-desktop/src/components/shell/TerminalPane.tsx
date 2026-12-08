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
 * and sends `0x03` (SIGINT) when there is not; `Ctrl+V` pastes. Everything
 * else is left to xterm, so the shell's own line editor keeps working.
 */

import { useEffect, useRef } from "react";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import {
  resizeShell,
  subscribeShellOutput,
  writeShellInput,
} from "../../stores/shellStore";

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
      } catch {
        return; // host not laid out yet (window minimized or zero-size)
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

    // Ctrl+C / Ctrl+V: the two combinations a terminal and an application
    // both want. Everything else falls through to the shell.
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
        void navigator.clipboard?.readText().then((text) => {
          if (text) writeShellInput(nodeId, encoder.encode(text));
        });
        return false;
      }
      return true;
    });

    // Output last: subscribing replays whatever the node sent before this pane
    // existed, and the first thing a Windows PTY sends is a DSR (`ESC[6n`) —
    // ConPTY paints nothing until it is answered, and xterm answers it through
    // `onData`. Wiring the input bindings first is what keeps that reply from
    // being generated into nothing (a blinking cursor and no prompt).
    const unsubscribe = subscribeShellOutput(nodeId, (bytes) => term.write(bytes));

    const observer = new ResizeObserver(() => syncSize());
    observer.observe(host);
    term.focus();

    return () => {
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