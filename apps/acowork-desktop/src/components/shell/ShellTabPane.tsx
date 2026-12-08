/**
 * The terminal that lives in a shell **tab** (ADR-130 §7.3).
 *
 * What the floating window used to own — titlebar, drag, resize, minimize,
 * z-order — is now the tab strip's business, and rightly so: a shell is a
 * place you work *beside* the chat, not a window on top of it. This component
 * therefore renders exactly three things:
 *
 * 1. a one-line status bar (what the PTY is, and the node's other sessions),
 * 2. the terminal itself (`TerminalPane`, keyed by PTY attempt so a reconnect
 *    gets a fresh xterm while a `ready` frame does not),
 * 3. an overlay when the session ended — exit, error and transport loss are
 *    three different sentences, and the user needs the sentence before the
 *    reconnect button.
 *
 * It is mounted by `FileEditorPanel` and stays mounted while its tab is open,
 * hidden when another tab is focused: an xterm torn down on tab switch would
 * lose the scrollback and the alt-screen a full-screen program is holding.
 */
import { useEffect, useState } from "react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { RotateCcw, TerminalSquare } from "lucide-react";
import type { ShellSessionState } from "../../lib/types";
import { shellTraffic, useShellStore } from "../../stores/shellStore";
import { TerminalPane } from "./TerminalPane";

export function ShellTabPane({
  nodeId,
  nodeName,
}: {
  nodeId: string;
  nodeName: string;
}) {
  const { t } = useTranslation();
  // The tab strip already names the node; the pane reads the live session so
  // it can say "connecting" / "pwsh · C:\…" instead of repeating the name.
  const session = useShellStore((s) => s.sessions[nodeId]);
  const reconnectShell = useShellStore((s) => s.reconnectShell);
  const traffic = shellTraffic(nodeId);

  if (!session) {
    // The tab outlived its session entry for one render (close raced with a
    // reconnect). Say so rather than painting an empty black rectangle.
    return (
      <div className="flex h-full items-center justify-center text-xs text-text-tertiary">
        {t("shell.sessionGone")}
      </div>
    );
  }

  const dead = session.status === "exited" || session.status === "error";

  return (
    <div className="relative flex h-full min-h-0 flex-col" data-testid="shell-tab-pane">
      <div className="flex h-7 shrink-0 items-center gap-2 border-b border-right-panel-border px-2 text-[11px] text-text-tertiary">
        <TerminalSquare className="h-3 w-3 shrink-0" aria-hidden />
        <StatusDot status={session.status} />
        <span className="min-w-0 flex-1 truncate" data-testid="shell-session-fact">
          {session.status === "connecting"
            ? t("shell.connecting")
            : session.status === "open"
              ? `${session.shell ?? "sh"}${session.cwd ? ` · ${session.cwd}` : ""}`
              : nodeName}
        </span>
        {traffic && (
          <span className="shrink-0 tabular-nums" data-testid="shell-traffic">
            {t("shell.traffic", {
              in: formatBytes(traffic.bytesIn),
              out: formatBytes(traffic.bytesOut),
            })}
          </span>
        )}
        <SessionMenu session={session} />
        {dead && (
          <button
            type="button"
            onClick={() => reconnectShell(nodeId)}
            title={t("shell.reconnect")}
            aria-label={t("shell.reconnect")}
            data-testid="shell-reconnect"
            className="flex h-5 w-5 items-center justify-center rounded text-text-tertiary hover:bg-[var(--color-accent)]/10 hover:text-text-secondary"
          >
            <RotateCcw className="h-3 w-3" />
          </button>
        )}
      </div>

      {/* Terminal surface. Kept mounted across exit/loss so the scrollback —
          the user's only evidence of what happened — survives. */}
      <div className="relative min-h-0 flex-1 bg-page-bg">
        <TerminalPane nodeId={nodeId} sessionKey={`${nodeId}:${session.attempt}`} />
        {dead && <DeadOverlay session={session} />}
      </div>
    </div>
  );
}

/**
 * One sentence for why the terminal is dead, most specific first.
 *
 * A refused upgrade reaches us as a policy close reason (`shell_session_limit`
 * and friends) with no HTTP status left to read, so the code is translated
 * rather than shown raw; anything else falls back to the node's own message.
 */
function deadReason(
  session: ShellSessionState,
  t: (key: string) => string,
): string {
  if (session.exit) return t(`shell.exitReason.${session.exit.reason}`);
  const code = session.error?.code;
  if (code) {
    const key = `shell.errorCode.${code}`;
    const translated = t(key);
    if (translated !== key) return translated;
  }
  if (session.transportLost) return t("shell.transportLost");
  return session.error?.message ?? t("shell.error");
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

/** Exit / error / transport-lost are three different sentences, not one. */
function DeadOverlay({ session }: { session: ShellSessionState }) {
  const { t } = useTranslation();
  const reconnectShell = useShellStore((s) => s.reconnectShell);
  const reason = deadReason(session, t);
  return (
    <div className="pointer-events-none absolute inset-x-0 bottom-0 flex items-end justify-between gap-3 bg-gradient-to-t from-black/45 to-transparent px-3 py-2 text-[11px] text-white/90">
      <span className="pointer-events-auto min-w-0 truncate" data-testid="shell-dead-reason">
        {reason}
        {session.exit?.code != null ? ` (${session.exit.code})` : ""}
      </span>
      <button
        type="button"
        onClick={() => reconnectShell(session.nodeId)}
        className="pointer-events-auto shrink-0 rounded bg-white/15 px-2 py-0.5 hover:bg-white/25"
      >
        {t("shell.reconnect")}
      </button>
    </div>
  );
}

function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KiB`;
  return `${(n / (1024 * 1024)).toFixed(1)} MiB`;
}

/**
 * The node's *other* live sessions, so the owner can see who else is on the
 * machine and reclaim it (ADR-130 §4.4/M5). Listing is a pull — refreshed each
 * time the menu opens — because the node owns that truth and the Desktop must
 * not pretend to know it.
 */
function SessionMenu({ session }: { session: ShellSessionState }) {
  const { t } = useTranslation();
  const refreshSessions = useShellStore((s) => s.refreshSessions);
  const killSession = useShellStore((s) => s.killSession);
  const others = useShellStore((s) => s.sessionLists[session.nodeId]) ?? [];
  const [open, setOpen] = useState(false);

  useEffect(() => {
    if (open) void refreshSessions(session.nodeId);
  }, [open, refreshSessions, session.nodeId]);

  return (
    <div className="relative">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        title={t("shell.sessions")}
        aria-label={t("shell.sessions")}
        aria-expanded={open}
        data-testid="shell-sessions-btn"
        className="flex h-5 items-center rounded px-1 text-text-tertiary hover:bg-[var(--color-accent)]/10 hover:text-text-secondary"
      >
        {others.length > 0 ? others.length : "···"}
      </button>
      {open && (
        <div
          className="absolute right-0 top-6 z-10 w-72 rounded-md border border-border-outer bg-modal-surface p-1 text-xs shadow-lg"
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