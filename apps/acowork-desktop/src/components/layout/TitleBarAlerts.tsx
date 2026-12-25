import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { AlertTriangle, Check, ChevronDown, Copy as CopyIcon } from "lucide-react";
import { useChatStore, STUCK_FORCE_RECONNECT_MS } from "../../stores/chatStore";
import { useGatewayStore } from "../../stores/gatewayStore";
import { useSettingsStore } from "../../stores/settingsStore";
import { useStatusBarStore } from "../../stores/statusBarStore";
import { useTranslation } from "../../i18n/useTranslation";
import { log } from "../../lib/logger";
import { useToast } from "../common/ToastProvider";
import { cn } from "../../lib/utils";
import { collectTitleBarAlerts, type TitleBarAlert } from "../../lib/alerts/titleBarAlerts";
import {
  DROPDOWN_ITEM_CLASS,
  DROPDOWN_ITEM_HOVER_CLASS,
  DROPDOWN_PANEL_CLASS,
} from "../common/dropdownTheme";

/**
 * THE title-bar alert slot.
 *
 * The bar used to carry up to three independent pills in the right cluster
 * (`ConnectionStatusPill`, `GatewayOutagePill`, `StatusPill`) that all said
 * "something about the connection is wrong" in three different visual
 * languages, and any two of them could be up at once — a screenshot from a
 * sleep/wake ended up showing a spinner pill, an amber pill and a raw
 * rumqttc error string, side by side, in whatever order the flex row laid
 * them out.
 *
 * So: ONE slot, right of the bot capsule (the empty middle zone — nothing
 * else lives there), showing the worst alert as a pill plus a `+N` chip when
 * there is more. Clicking either opens the full list, where each row keeps
 * its own action (re-connect) and detail text (copyable — the message is
 * often a stack trace).
 *
 * Which alerts exist, and their order, is `lib/alerts/titleBarAlerts.ts` —
 * pure and tested on its own. This component only renders and dispatches.
 */
export function TitleBarAlerts(): React.ReactElement | null {
  const { t } = useTranslation();
  const { addToast } = useToast();
  const effectiveConnection = useChatStore((s) => s.effectiveConnection);
  const staleSince = useChatStore((s) => s.staleSince);
  const gatewayStatus = useGatewayStore((s) => s.status);
  const gatewayUnreachable = useGatewayStore((s) => s.gatewayUnreachable);
  const localState = useGatewayStore((s) => s.localState);
  const gatewayUrl = useSettingsStore((s) => s.gatewayUrl);
  const statusMessage = useStatusBarStore((s) => s.message);
  const statusType = useStatusBarStore((s) => s.type);
  const statusVisible = useStatusBarStore((s) => s.visible);

  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);
  const [now, setNow] = useState(() => Date.now());
  const [anchor, setAnchor] = useState<{ top: number; left: number } | null>(null);
  const triggerRef = useRef<HTMLDivElement | null>(null);
  const panelRef = useRef<HTMLDivElement | null>(null);

  const alerts = collectTitleBarAlerts(
    {
      effectiveConnection,
      staleSince,
      gatewayStatus,
      gatewayUnreachable,
      gatewayUrl,
      localState,
      statusVisible,
      statusMessage,
      statusType,
    },
    t,
    STUCK_FORCE_RECONNECT_MS,
  );

  const top = alerts[0];
  const restCount = alerts.length - 1;
  const countdownAt = top?.countdownAt;

  // The 1 Hz tick only runs while a countdown is actually on screen.
  useEffect(() => {
    if (countdownAt == null) return;
    setNow(Date.now());
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [countdownAt]);

  // The last alert went away while its menu was open — nothing left to list.
  useEffect(() => {
    if (alerts.length === 0) setOpen(false);
  }, [alerts.length]);

  useEffect(() => {
    setCopied(false);
  }, [statusMessage]);

  const close = useCallback(() => setOpen(false), []);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") close();
    };
    // The anchor was measured once; a resize would leave the panel floating
    // off its pill, so drop it instead.
    const onResize = () => close();
    const onPointer = (e: PointerEvent) => {
      const target = e.target as Node;
      // The panel is portalled to <body>, so it is outside `triggerRef` and
      // needs its own check — otherwise the very first click on a row's copy
      // or action button would close the menu before the click lands.
      if (triggerRef.current?.contains(target) || panelRef.current?.contains(target)) return;
      close();
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("resize", onResize);
    window.addEventListener("pointerdown", onPointer, true);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("pointerdown", onPointer, true);
    };
  }, [open, close]);

  // Anchor the portal under the pill, clamped so the panel cannot run off the
  // right edge (the slot sits mid-bar; the panel is wider than the pill).
  useLayoutEffect(() => {
    if (!open) return;
    const rect = triggerRef.current?.getBoundingClientRect();
    if (!rect) return;
    const width = 360;
    setAnchor({
      top: rect.bottom + 4,
      left: Math.max(8, Math.min(rect.left, window.innerWidth - width - 8)),
    });
  }, [open]);

  const run = useCallback(async (alert: TitleBarAlert) => {
    setBusy(true);
    try {
      await invoke(alert.action === "connect" ? "connect_mqtt" : "force_reconnect_mqtt");
    } catch (err) {
      log.warn("[title-bar-alerts] action failed:", alert.action, err);
      // `connect_mqtt` failing is a dead-looking button otherwise.
      if (alert.action === "connect") addToast({ type: "error", message: String(err) });
    } finally {
      setBusy(false);
    }
  }, [addToast]);

  const copyDetail = useCallback((text: string) => {
    void navigator.clipboard
      .writeText(text)
      .then(() => {
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1500);
      })
      // Clipboard can fail under a hardened WKWebView policy — the row still
      // shows the text, so fail silently.
      .catch(() => {});
  }, []);

  if (!top) return null;

  const secondsRemaining =
    countdownAt != null ? Math.max(0, Math.ceil((countdownAt - now) / 1000)) : null;
  const retryText =
    secondsRemaining === null
      ? null
      : secondsRemaining === 1
        ? t("chatPanel.connectionBanner.retryInOneSecond")
        : t("chatPanel.connectionBanner.retryIn", { seconds: secondsRemaining });

  const isError = top.severity === "error";

  return (
    <div ref={triggerRef} className="pointer-events-auto relative">
      <div
        role="status"
        aria-live="polite"
        data-testid="title-bar-alerts"
        className={cn(
          "inline-flex h-6 min-w-0 max-w-full items-center gap-1 rounded-md border pl-2 pr-1 text-xs",
          isError
            ? "border-danger-border/70 bg-danger-surface-hover text-danger-text"
            : "border-warning-border/70 bg-warning-surface-hover text-warning-quiet",
        )}
      >
        <AlertTriangle
          className={cn("h-3.5 w-3.5 shrink-0 animate-pulse", isError ? "text-danger" : "text-warning")}
          aria-hidden="true"
        />
        <span className="truncate" data-testid="title-bar-alerts-label">
          {top.label}
        </span>
        {retryText !== null && !top.action && (
          <span className="shrink-0 tabular-nums" data-testid="title-bar-alerts-countdown">
            {retryText}
          </span>
        )}
        {top.action && (
          <button
            type="button"
            data-testid={
              top.action === "connect"
                ? "title-bar-alerts-connect"
                : "title-bar-alerts-reconnect"
            }
            onClick={() => void run(top)}
            disabled={busy}
            className={cn(
              "shrink-0 rounded border px-1.5 text-xs font-medium transition-colors",
              "border-warning-border/70 text-warning-quiet hover:bg-warning-surface",
              busy && "opacity-60",
            )}
          >
            {top.action === "connect"
              ? t("chatPanel.connectionBanner.connectNow")
              : t("chatPanel.connectionBanner.reconnectNow")}
          </button>
        )}
        <button
          type="button"
          data-testid="title-bar-alerts-toggle"
          onClick={() => setOpen((v) => !v)}
          aria-expanded={open}
          aria-label={t("titleBar.alerts.open", { count: alerts.length })}
          title={restCount > 0 ? t("titleBar.alerts.moreHint", { count: restCount }) : t("titleBar.alerts.title")}
          className={cn(
            "inline-flex shrink-0 items-center gap-0.5 rounded px-1 transition-colors",
            "hover:bg-[var(--color-accent)]/15 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)]/40",
          )}
        >
          {restCount > 0 && (
            <span className="tabular-nums" data-testid="title-bar-alerts-more">
              +{restCount}
            </span>
          )}
          <ChevronDown
            className={cn("h-3 w-3 transition-transform", open && "rotate-180")}
            aria-hidden="true"
          />
        </button>
      </div>

      {open &&
        anchor &&
        createPortal(
          <div
            ref={panelRef}
            role="dialog"
            aria-label={t("titleBar.alerts.title")}
            data-testid="title-bar-alerts-panel"
            style={{ position: "fixed", top: anchor.top, left: anchor.left, width: 360 }}
            // No scroll container: the collector emits at most one alert per
            // source (three today), so the panel is short by construction and
            // an `overflow-y-auto` here would only ship an OS scrollbar.
            className={DROPDOWN_PANEL_CLASS}
          >
            {alerts.map((alert) => (
              <div
                key={alert.id}
                data-testid={`title-bar-alert-${alert.id}`}
                className={cn(DROPDOWN_ITEM_CLASS, DROPDOWN_ITEM_HOVER_CLASS, "items-start gap-2")}
              >
                <AlertTriangle
                  className={cn(
                    "mt-0.5 h-3.5 w-3.5 shrink-0",
                    alert.severity === "error" ? "text-danger" : "text-warning",
                  )}
                  aria-hidden="true"
                />
                <span className="min-w-0 flex-1 break-words">
                  {/* The pill only had room for the label; here the hint or
                      the full message gets its own line. The status message
                      *is* its own detail, so it is not printed twice. */}
                  <span className="block">{alert.label}</span>
                  {alert.detail && alert.detail !== alert.label && (
                    <span className="block text-text-tertiary">{alert.detail}</span>
                  )}
                </span>
                {alert.detail && alert.detail === alert.label && (
                  <button
                    type="button"
                    data-testid={`title-bar-alert-${alert.id}-copy`}
                    onClick={() => copyDetail(alert.detail as string)}
                    aria-label={t("common.ariaLabelCopyError")}
                    title={copied ? t("common.copied") : t("common.copy")}
                    className="shrink-0 rounded p-1 text-text-tertiary hover:text-text-primary"
                  >
                    {copied ? <Check className="h-3 w-3" /> : <CopyIcon className="h-3 w-3" aria-hidden="true" />}
                  </button>
                )}
                {alert.action && (
                  <button
                    type="button"
                    data-testid={`title-bar-alert-${alert.id}-action`}
                    onClick={() => void run(alert)}
                    disabled={busy}
                    className={cn(
                      "shrink-0 rounded border border-warning-border/70 px-1.5 text-xs font-medium text-warning-quiet transition-colors hover:bg-warning-surface",
                      busy && "opacity-60",
                    )}
                  >
                    {alert.action === "connect"
                      ? t("chatPanel.connectionBanner.connectNow")
                      : t("chatPanel.connectionBanner.reconnectNow")}
                  </button>
                )}
              </div>
            ))}
          </div>,
          document.body,
        )}
    </div>
  );
}
