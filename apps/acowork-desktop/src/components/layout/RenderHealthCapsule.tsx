/**
 * Render-health capsule for the title bar.
 *
 * The short verdict of the render-health monitor: is the UI re-rendering
 * abnormally often? The pill sits at the left edge of the title bar's middle
 * zone, so it is visible on every view without stealing content height — the
 * same family as `ConnectionStatusPill` / `GatewayOutagePill`, except this one
 * is a DEBUG-ONLY diagnostic and is therefore off by default.
 *
 * It renders nothing unless the user turned the monitor on (Settings →
 * General → Log setup). The numbers behind the verdict live in the tooltip;
 * the per-event detail lives in the desktop log file.
 */
import { useSyncExternalStore } from "react";
import { Activity } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import {
  getRenderHealth,
  subscribeRenderHealth,
} from "../../lib/renderHealth";
import { Tooltip } from "../common/Tooltip";
import { cn } from "../../lib/utils";

export function RenderHealthCapsule(): React.ReactElement | null {
  const { t } = useTranslation();
  const health = useSyncExternalStore(subscribeRenderHealth, getRenderHealth);

  if (!health.enabled) return null;

  const measured = health.commitsPerSec > 0;
  const label = health.storm
    ? t("settings.renderHealthStorm")
    : measured
      ? t("settings.renderHealthNormal")
      : t("settings.renderHealthIdle");

  return (
    <Tooltip
      position="bottom"
      maxWidth="260px"
      content={`${t("settings.renderHealthTooltip", {
        rate: health.commitsPerSec,
        worst: health.worstCommitMs,
        longTasks: health.longTasks,
      })} — ${t("settings.renderHealthLogHint")}`}
    >
      <span
        role="status"
        aria-live="polite"
        data-testid="render-health-capsule"
        aria-label={t("settings.renderHealth")}
        className={cn(
          "pointer-events-auto inline-flex h-6 shrink-0 items-center gap-1.5 rounded-full pl-2 pr-2.5 text-xs font-medium",
          health.storm
            ? "bg-danger-surface text-danger-text"
            : "bg-black/[0.06] text-text-secondary dark:bg-white/[0.10]",
        )}
      >
        <Activity className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
        <span className="shrink-0">{label}</span>
      </span>
    </Tooltip>
  );
}
