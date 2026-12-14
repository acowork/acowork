import { Layers } from "lucide-react";
import { useLayoutStore } from "../../stores/layoutStore";
import { useTranslation } from "../../i18n/useTranslation";
import { composerModelPillDrawer } from "../../lib/ui-styles";
import { Tooltip } from "../common/Tooltip";

/**
 * The composer's model slot when there is NO model to pick.
 *
 * Both composers used to render nothing there (`availableModels.length > 0 &&
 * <ModelMenu/>`), which on a machine with no provider configured meant a
 * composer with no model indicator and no hint that one was needed — the user
 * only found out when a send failed. This is the same pill, spelled as the
 * action it is: one click opens Settings on the Providers tab, which is the
 * only place the problem can be fixed.
 */
export function ConfigureModelButton() {
  const { t } = useTranslation();
  const open = () => useLayoutStore.getState().requestSettingsTab("providers");
  return (
    <Tooltip content={t("chatPanel.configureModelTip")}>
      <button
        type="button"
        onClick={open}
        data-testid="configure-model"
        className={`${composerModelPillDrawer} max-w-full`}
      >
        <Layers size={14} className="shrink-0" />
        <span className="truncate text-xs">{t("chatPanel.configureModel")}</span>
      </button>
    </Tooltip>
  );
}
