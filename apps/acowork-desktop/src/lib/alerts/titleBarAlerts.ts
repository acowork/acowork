/**
 * Title-bar alert collection — the ONE list of "something is wrong" items
 * the title bar shows (ADR: the title bar has one alert slot, not a row of
 * competing pills).
 *
 * Three subsystems independently decide a connection problem is worth
 * telling the user about (the MQTT watchdog, the Gateway reachability
 * budget, the transient status message). They used to render three pills in
 * the right cluster: a "Reconnecting…" pill, a "Gateway unreachable" pill
 * and a status message repeating one of them — and any two of them could be
 * up at once, in whatever order the cluster happened to lay out.
 *
 * Each source now only *reports* an alert; this module turns them into one
 * ordered list, and `TitleBarAlerts` renders the top of it in a fixed slot
 * with the rest behind a dropdown. Adding a source means adding a rule here,
 * never a pill to the title bar.
 *
 * Pure: no React, no store access — the caller passes a snapshot, so the
 * ordering and the "how many alerts" decision are testable on their own.
 */
import type { ConnectionStatus } from "../../stores/chatStore";
import type { StatusType } from "../../stores/statusBarStore";
import type { GatewayStatus, LocalGatewayState } from "../types";
import { isLoopbackGatewayUrl } from "../gatewayUrl";

export type AlertSeverity = "error" | "warning" | "info";

/** What the user can do about the alert, if anything. Resolved to a Tauri
 *  command by the component (`reconnect` → `force_reconnect_mqtt`,
 *  `connect` → `connect_mqtt`). */
export type AlertAction = "reconnect" | "connect";

export interface TitleBarAlert {
  /** Stable id of the *source* rule, so React keys and the "top alert"
   *  decision do not depend on the message text. */
  id: string;
  severity: AlertSeverity;
  label: string;
  /** Full text behind the label (the status message, the hint). */
  detail?: string;
  action?: AlertAction;
  /** Wall-clock deadline the pill counts down to (the watchdog's forced
   *  reconnect). */
  countdownAt?: number;
}

export interface TitleBarAlertSnapshot {
  effectiveConnection: ConnectionStatus;
  staleSince: number | null;
  gatewayStatus: GatewayStatus;
  gatewayUnreachable: boolean;
  gatewayUrl: string;
  localState: LocalGatewayState;
  statusVisible: boolean;
  statusMessage: string;
  statusType: StatusType;
}

/** i18n lookup, injected so this module stays free of the i18n singleton. */
export type Translate = (key: string, options?: Record<string, unknown>) => string;

const SEVERITY_RANK: Record<AlertSeverity, number> = { error: 0, warning: 1, info: 2 };

/**
 * Collect every alert that should be visible right now, worst first.
 *
 * Ties keep source order (Gateway, then connection, then status message) so
 * the pill never jumps between two equally serious alerts.
 */
export function collectTitleBarAlerts(
  snapshot: TitleBarAlertSnapshot,
  t: Translate,
  staleForcedReconnectMs: number,
): TitleBarAlert[] {
  const alerts: TitleBarAlert[] = [];

  // 1. The Gateway itself is not answering. Its own 5 s budget
  //    (`UNREACHABLE_HINT_MS`) already filtered out a self-healing blip.
  if (snapshot.gatewayUnreachable) {
    const label = isLoopbackGatewayUrl(snapshot.gatewayUrl)
      ? snapshot.localState === "starting"
        ? t("splashScreen.bannerStarting")
        : t("splashScreen.bannerNotRunning")
      : t("splashScreen.bannerRemoteDown");
    alerts.push({
      id: "gateway-unreachable",
      severity: "error",
      label,
      detail: t("titleBar.gatewayUnreachableHint"),
    });
  }

  // 2. The realtime (MQTT) link. `connecting` / `reconnecting` are dials in
  //    flight and stay silent — the watchdog promotes a truly stuck one to
  //    `stale` after STUCK_FORCE_RECONNECT_MS, and that is what speaks.
  //    `idle` right after boot is a race with the Rust client, not an outage.
  const bootRace =
    snapshot.effectiveConnection === "idle" && snapshot.gatewayStatus === "connected";
  if (!bootRace) {
    switch (snapshot.effectiveConnection) {
      case "stale":
        alerts.push({
          id: "connection-stale",
          severity: "warning",
          label: t("chatPanel.connectionBanner.stale"),
          countdownAt:
            snapshot.staleSince !== null ? snapshot.staleSince + staleForcedReconnectMs : undefined,
        });
        break;
      case "disconnected":
        alerts.push({
          id: "connection-disconnected",
          severity: "error",
          label: t("chatPanel.connectionBanner.disconnected"),
          action: "reconnect",
        });
        break;
      case "idle":
        alerts.push({
          id: "connection-idle",
          severity: "warning",
          label: t("chatPanel.connectionBanner.idle"),
          action: "connect",
        });
        break;
      default:
        break;
    }
  }

  // 3. A transient message some subsystem posted (e.g. "Gateway connection
  //    failed"). Free-form text, so it is the one alert with no action.
  if (snapshot.statusVisible && snapshot.statusMessage) {
    alerts.push({
      id: "status-message",
      severity: snapshot.statusType === "error" ? "error" : snapshot.statusType === "warning" ? "warning" : "info",
      label: snapshot.statusMessage,
      detail: snapshot.statusMessage,
    });
  }

  return alerts
    .map((alert, index) => ({ alert, index }))
    .sort((a, b) => SEVERITY_RANK[a.alert.severity] - SEVERITY_RANK[b.alert.severity] || a.index - b.index)
    .map(({ alert }) => alert);
}
