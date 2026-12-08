/**
 * The non-modal shell window layer (ADR-129 §7.3).
 *
 * Non-modal on purpose: a shell is a tool you keep an eye on while you keep
 * working in the chat behind it. There is no backdrop, no focus trap and no
 * `role="dialog"` — the frame reuses `DIALOG_FRAME_CLASS` only for its
 * *appearance* so the chrome matches every other sheet.
 *
 * One component renders all windows, reading `shellStore`; that is what keeps
 * z-order and cascade consistent across nodes (a per-window component could
 * not see its siblings). Geometry is memory-only — a reload must not
 * resurrect a window whose PTY is gone.
 */

import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "../../i18n/useTranslation";
import { ChevronDown, Minus, RotateCcw, X, TerminalSquare } from "lucide-react";
import { DIALOG_FRAME_CLASS } from "../../lib/dialogChrome";
import { cn } from "../../lib/utils";
import {
  SHELL_MIN_SIZE,
  shellTraffic,
  useShellStore,
} from "../../stores/shellStore";
import type { ShellSessionState } from "../../lib/types";
import { TerminalPane } from "./TerminalPane";

/** Above the app shell, below true modals (settings/search sit at 50+). */
const LAYER_Z = 40;

export function ShellWindowHost() {
  const sessions = useShellStore((s) => s.sessions);
  const list = Object.values(sessions);
  if (list.length === 0) return null;
  const minimized = list.filter((session) => session.window.minimized);
  return (
    <div className="pointer-events-none absolute inset-0 overflow-hidden" style={{ zIndex: LAYER_Z }}>
      {list
        .filter((session) => !session.window.minimized)
        .map((session) => (
          <ShellWindow key={session.nodeId} session={session} />
        ))}
      {minimized.length > 0 && (
        // One flex tray, not one absolutely-positioned chip per window: with
        // every chip at the same coordinates they stacked on top of each other
        // and only the last was clickable.
        <div
          className="pointer-events-none absolute bottom-3 left-4 flex max-w-[70%] flex-wrap gap-2"
          data-testid="shell-minimized-tray"
        >
          {minimized.map((session) => (
            <MinimizedChip key={session.nodeId} session={session} />
          ))}
        </div>
      )}
    </div>
  );
}

function MinimizedChip({ session }: { session: ShellSessionState }) {
  const focusShell = useShellStore((s) => s.focusShell);
  return (
    <button
      type="button"
      onClick={() => focusShell(session.nodeId)}
      title={session.nodeName}
      data-testid="shell-minimized-chip"
      className={cn(
        "pointer-events-auto flex items-center gap-1.5 rounded-full border border-border-outer bg-modal-surface px-3 py-1.5 text-xs text-text-secondary shadow-[0_8px_24px_rgba(0,0,0,0.18)]",
      )}
    >
      <TerminalSquare className="h-3.5 w-3.5" aria-hidden />
      <span className="max-w-[10rem] truncate">{session.nodeName}</span>
      <StatusDot status={session.status} />
    </button>
  );
}

function StatusDot({ status }: { status: ShellSessionState["status"] }) {
  const tone =
    status === "open"
      ? "bg-ok-solid"
      : status === "connecting"
        ? "bg-loading"
        : status === "exited"
          ? "bg-text-tertiary"
          : "bg-danger-solid";
  return <span className={cn("h-1.5 w-1.5 shrink-0 rounded-full", tone)} aria-hidden />;
}

function ShellWindow({ session }: { session: ShellSessionState }) {
  const { t } = useTranslation();
  const focusShell = useShellStore((s) => s.focusShell);
  const closeShell = useShellStore((s) => s.closeShell);
  const setWindow = useShellStore((s) => s.setWindow);
  const reconnectShell = useShellStore((s) => s.reconnectShell);
  const [menuOpen, setMenuOpen] = useState(false);

  const dragRef = useRef<{ dx: number; dy: number } | null>(null);
  const { x, y, w, h, z } = session.window;

  const onTitlePointerDown = useCallback(
    (event: React.PointerEvent) => {
      if (event.button !== 0) return;
      // The buttons inside the titlebar must not start a drag.
      if ((event.target as HTMLElement).closest("button")) return;
      focusShell(session.nodeId);
      dragRef.current = { dx: event.clientX - x, dy: event.clientY - y };
      (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    },
    [focusShell, session.nodeId, x, y],
  );

  const onTitlePointerMove = useCallback(
    (event: React.PointerEvent) => {
      const drag = dragRef.current;
      if (!drag) return;
      setWindow(session.nodeId, {
        x: Math.max(0, event.clientX - drag.dx),
        y: Math.max(0, event.clientY - drag.dy),
      });
    },
    [session.nodeId, setWindow],
  );

  const endDrag = useCallback((event: React.PointerEvent) => {
    dragRef.current = null;
    const el = event.currentTarget as HTMLElement;
    if (el.hasPointerCapture?.(event.pointerId)) el.releasePointerCapture(event.pointerId);
  }, []);

  const onResizePointerDown = useCallback(
    (event: React.PointerEvent) => {
      event.stopPropagation();
      const startX = event.clientX;
      const startY = event.clientY;
      const startW = w;
      const startH = h;
      const target = event.currentTarget as HTMLElement;
      target.setPointerCapture(event.pointerId);
      const move = (e: PointerEvent) => {
        setWindow(session.nodeId, {
          w: Math.max(SHELL_MIN_SIZE.w, startW + (e.clientX - startX)),
          h: Math.max(SHELL_MIN_SIZE.h, startH + (e.clientY - startY)),
        });
      };
      const up = () => {
        target.releasePointerCapture?.(event.pointerId);
        target.removeEventListener("pointermove", move);
        target.removeEventListener("pointerup", up);
      };
      target.addEventListener("pointermove", move);
      target.addEventListener("pointerup", up);
    },
    [h, session.nodeId, setWindow, w],
  );

  const busy = session.status === "connecting";
  const dead = session.status === "exited" || session.status === "error";

  return (
    <div
      className={cn(
        DIALOG_FRAME_CLASS,
        "pointer-events-auto absolute flex flex-col overflow-hidden",
      )}
      style={{ left: x, top: y, width: w, height: h, zIndex: z }}
      onPointerDown={() => focusShell(session.nodeId)}
      data-testid="shell-window"
    >
      {/* Titlebar: drag handle + name + traffic + session list + window keys */}
      <div
        className="flex h-9 shrink-0 cursor-move items-center gap-2 border-b border-border-outer px-3 text-xs text-text-secondary select-none"
        onPointerDown={onTitlePointerDown}
        onPointerMove={onTitlePointerMove}
        onPointerUp={endDrag}
        onPointerCancel={endDrag}
      >
        <TerminalSquare className="h-3.5 w-3.5 shrink-0" aria-hidden />
        <span className="min-w-0 truncate font-medium">{session.nodeName}</span>
        <StatusDot status={session.status} />
        <span className="min-w-0 flex-1 truncate text-text-tertiary">
          {busy
            ? t("shell.connecting")
            : session.status === "open"
              ? `${session.shell ?? "sh"} · ${session.cwd ?? ""}`
              : ""}
        </span>
        <SessionMenu
          session={session}
          open={menuOpen}
          onToggle={() => setMenuOpen((v) => !v)}
        />
        {dead && (
          <button
            type="button"
            onClick={() => reconnectShell(session.nodeId)}
            title={t("shell.reconnect")}
            aria-label={t("shell.reconnect")}
            data-testid="shell-reconnect"
            className="flex h-6 w-6 items-center justify-center rounded text-text-tertiary hover:bg-[var(--color-accent)]/10 hover:text-text-secondary"
          >
            <RotateCcw className="h-3.5 w-3.5" />
          </button>
        )}
        <button
          type="button"
          onClick={() => setWindow(session.nodeId, { minimized: true })}
          title={t("shell.minimize")}
          aria-label={t("shell.minimize")}
          data-testid="shell-minimize"
          className="flex h-6 w-6 items-center justify-center rounded text-text-tertiary hover:bg-[var(--color-accent)]/10 hover:text-text-secondary"
        >
          <Minus className="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          onClick={() => closeShell(session.nodeId)}
          title={t("shell.close")}
          aria-label={t("shell.close")}
          data-testid="shell-close"
          className="flex h-6 w-6 items-center justify-center rounded text-text-tertiary hover:bg-danger-solid/10 hover:text-danger-solid"
        >
          <X className="h-3.5 w-3.5" />
        </button>
      </div>

      {/* Terminal surface. Kept mounted across exit/loss so the scrollback
          (the user's only evidence of what happened) survives. */}
      <div className="relative min-h-0 flex-1 bg-page-bg">
        <TerminalPane
          nodeId={session.nodeId}
          sessionKey={`${session.nodeId}:${session.attempt}`}
        />
        {dead && <DeadOverlay session={session} />}
      </div>

      <div
        className="absolute bottom-0 right-0 h-3 w-3 cursor-nwse-resize"
        onPointerDown={onResizePointerDown}
        data-testid="shell-resize-handle"
        aria-hidden
      />
    </div>
  );
}

/** Exit / error / transport-lost are three different sentences, not one. */
function DeadOverlay({ session }: { session: ShellSessionState }) {
  const { t } = useTranslation();
  const reconnectShell = useShellStore((s) => s.reconnectShell);
  const traffic = shellTraffic(session.nodeId);
  const reason = session.transportLost
    ? t("shell.transportLost")
    : session.exit
      ? t(`shell.exitReason.${session.exit.reason}`)
      : (session.error?.message ?? t("shell.error"));
  return (
    <div className="pointer-events-none absolute inset-x-0 bottom-0 flex items-end justify-between gap-3 bg-gradient-to-t from-black/45 to-transparent px-3 py-2 text-[11px] text-white/90">
      <span className="pointer-events-auto min-w-0 truncate" data-testid="shell-dead-reason">
        {reason}
        {session.exit?.code != null ? ` (${session.exit.code})` : ""}
      </span>
      <span className="pointer-events-auto flex shrink-0 items-center gap-2">
        {traffic && (
          <span className="text-white/60">
            {t("shell.traffic", {
              in: formatBytes(traffic.bytesIn),
              out: formatBytes(traffic.bytesOut),
            })}
          </span>
        )}
        <button
          type="button"
          onClick={() => reconnectShell(session.nodeId)}
          className="rounded bg-white/15 px-2 py-0.5 hover:bg-white/25"
        >
          {t("shell.reconnect")}
        </button>
      </span>
    </div>
  );
}

function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KiB`;
  return `${(n / (1024 * 1024)).toFixed(1)} MiB`;
}

/**
 * The session dropdown: every live session on this node, so the owner can see
 * who else is on the machine and reclaim it (ADR-129 §4.4/M5). Listing is a
 * pull — refreshed each time the menu opens — because the node owns that
 * truth and this window must not pretend to know it.
 */
function SessionMenu({
  session,
  open,
  onToggle,
}: {
  session: ShellSessionState;
  open: boolean;
  onToggle: () => void;
}) {
  const { t } = useTranslation();
  const refreshSessions = useShellStore((s) => s.refreshSessions);
  const killSession = useShellStore((s) => s.killSession);
  const others = useShellStore((s) => s.sessionLists[session.nodeId]) ?? [];

  useEffect(() => {
    if (open) void refreshSessions(session.nodeId);
  }, [open, refreshSessions, session.nodeId]);

  return (
    <div className="relative">
      <button
        type="button"
        onClick={onToggle}
        title={t("shell.sessions")}
        aria-label={t("shell.sessions")}
        aria-expanded={open}
        data-testid="shell-sessions-btn"
        className="flex h-6 w-6 items-center justify-center rounded text-text-tertiary hover:bg-[var(--color-accent)]/10 hover:text-text-secondary"
      >
        <ChevronDown className="h-3.5 w-3.5" />
      </button>
      {open && (
        <div
          className={cn(
            DIALOG_FRAME_CLASS,
            "absolute right-0 top-7 z-10 w-72 overflow-hidden p-1 text-xs",
          )}
          data-testid="shell-sessions-menu"
        >
          <div className="px-2 py-1 text-text-tertiary">{t("shell.sessionsHint")}</div>
          {others.length === 0 && (
            <div className="px-2 py-1.5 text-text-tertiary">{t("shell.noSessions")}</div>
          )}
          {others.map((view) => {
            const isSelf = view.session_id === session.sessionId;
            return (
              <div
                key={view.session_id}
                className="flex items-center gap-2 rounded px-2 py-1 hover:bg-[var(--color-accent)]/10"
              >
                <span className="min-w-0 flex-1 truncate">
                  {view.subject ?? t("shell.anonymous")}
                </span>
                <span className="shrink-0 text-text-tertiary">
                  {formatBytes(view.bytes_in + view.bytes_out)}
                </span>
                {isSelf ? (
                  <span className="shrink-0 text-text-tertiary">{t("shell.thisSession")}</span>
                ) : (
                  <button
                    type="button"
                    onClick={() => void killSession(session.nodeId, view.session_id)}
                    className="shrink-0 rounded px-1.5 py-0.5 text-danger-solid hover:bg-danger-solid/10"
                  >
                    {t("shell.kill")}
                  </button>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}