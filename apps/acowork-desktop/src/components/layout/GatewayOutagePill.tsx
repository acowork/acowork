/**
 * Gateway-unreachable pill for the title bar.
 *
 * It is the visible half of `gatewayConnectivity`'s `gatewayUnreachable`
 * signal — the signal itself only ever flipped a store flag, so with the
 * gateway switcher gone from the title bar nothing on screen reported a
 * dead server. The switcher now lives in the sidebar account menu; this pill
 * is what stays behind so the outage is still visible on every view.
 *
 * Deliberately NOT a button: switching servers is the account menu's job now
 * (sidebar foot → Switch gateway server), and a pill that opens a second
 * address picker would be the same decision in two places. The tooltip says
 * where the fix lives.
 *
 * The copy follows the address, exactly as the switcher's pill did: a
 * loopback address that is not running and a remote address that is down are
 * different problems with different fixes.
 */
import { AlertTriangle } from "lucide-react";
import { useGatewayStore } from "../../stores/gatewayStore";
import { useSettingsStore } from "../../stores/settingsStore";
import { useTranslation } from "../../i18n/useTranslation";
import { isLoopbackGatewayUrl } from "../../lib/gatewayUrl";
import { Tooltip } from "../common/Tooltip";

export function GatewayOutagePill(): React.ReactElement | null {
  const { t } = useTranslation();
  const gatewayUnreachable = useGatewayStore((s) => s.gatewayUnreachable);
  const localState = useGatewayStore((s) => s.localState);
  const gatewayUrl = useSettingsStore((s) => s.gatewayUrl);
  if (!gatewayUnreachable) return null;

  const label = isLoopbackGatewayUrl(gatewayUrl)
    ? localState === "starting"
      ? t("splashScreen.bannerStarting")
      : t("splashScreen.bannerNotRunning")
    : t("splashScreen.bannerRemoteDown");

  return (
    <Tooltip content={t("titleBar.gatewayUnreachableHint")} position="bottom">
      <span
        role="status"
        aria-live="polite"
        data-testid="gateway-outage-pill"
        aria-label={t("titleBar.gatewayStatus")}
        className="inline-flex h-6 shrink-0 items-center gap-1.5 rounded-full bg-warning-solid pl-2.5 pr-2 text-xs font-medium text-white"
      >
        {/* Breathing = the outage is live and unattended. Pinned to the icon,
            not the whole pill: pulsing the label reads as a rendering bug. */}
        <AlertTriangle className="h-3.5 w-3.5 shrink-0 animate-pulse" aria-hidden="true" />
        <span className="shrink-0">{label}</span>
      </span>
    </Tooltip>
  );
}