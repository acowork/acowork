/**
 * Confirm before quitting a left-nav hosted app when the canvas may have
 * unsaved edits (`*:dirty` API, or conservative DOC handoff without that API).
 */
import { useTranslation } from "../../i18n/useTranslation";
import { useHostedAppDocumentStore } from "../../stores/hostedAppDocumentStore";
import { useLayoutStore } from "../../stores/layoutStore";
import { ConfirmDialog } from "./ConfirmDialog";

export function HostedAppQuitPromptHost() {
    const { t } = useTranslation();
    const pendingQuitAppId = useHostedAppDocumentStore((s) => s.pendingQuitAppId);
    const confirmQuit = useHostedAppDocumentStore((s) => s.confirmQuit);
    const cancelQuit = useHostedAppDocumentStore((s) => s.cancelQuit);
    const quitHostedApp = useLayoutStore((s) => s.quitHostedApp);

    return (
        <ConfirmDialog
            open={pendingQuitAppId != null}
            title={t("extensions.quitUnsavedTitle")}
            message={t("extensions.quitUnsavedMessage")}
            confirmLabel={t("extensions.quitUnsavedConfirm")}
            destructive
            onCancel={cancelQuit}
            onConfirm={() => {
                const id = confirmQuit();
                if (id) quitHostedApp(id);
            }}
        />
    );
}
