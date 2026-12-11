/**
 * Render-health switch — Settings → General → Log setup.
 *
 * Turns the render-health monitor on or off. Off by default: the monitor
 * only exists in DEBUG builds and the user opts into it.
 *
 * When it is on, the title bar shows a status capsule (the short verdict)
 * and every anomaly is written to the desktop log file (the detail).
 *
 * DEBUG BUILDS ONLY: the caller renders this row behind
 * `import.meta.env.DEV`, so a release bundle carries neither the row nor
 * the probe behind it.
 */

import { useSyncExternalStore } from "react";
import { useTranslation } from "../../i18n/useTranslation";
import {
  getRenderHealth,
  subscribeRenderHealth,
} from "../../lib/renderHealth";
import {
  disableRenderHealth,
  enableRenderHealth,
  RENDER_RATE_THRESHOLD,
} from "../../lib/renderRateProbe";
import { SettingsRow } from "./SettingsSection";
import { Switch } from "../common/Switch";

export function RenderHealthRow() {
  const { t } = useTranslation();
  const health = useSyncExternalStore(subscribeRenderHealth, getRenderHealth);

  const on = health.enabled;

  return (
    <SettingsRow
      title={t("settings.renderHealth")}
      description={t("settings.renderHealthHint", {
        threshold: RENDER_RATE_THRESHOLD,
      })}
      control={
        <Switch
          checked={on}
          onChange={(v) => {
            if (v) enableRenderHealth();
            else disableRenderHealth();
          }}
        />
      }
    />
  );
}
