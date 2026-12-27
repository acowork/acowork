/**
 * Launch-time local-node question — replaces the AgentList amber banner
 * (ADR-087 follow-up).
 *
 * The banner asked the same thing but had to keep a lifetime: it was fed by
 * one `local_node_status` read, so once the user started the node it kept
 * showing "no local Node" until the app was reloaded. A modal has no such
 * state to maintain — it is answered, and it is gone.
 *
 * One question per launch, in remote AND relay modes (Local mode's Gateway
 * spawns its own node; relay is a remote Gateway too — `create_local_node`
 * reaches it over the ADR-134 `/node-tunnel` WSS path):
 *   - already running      → nothing;
 *   - enrolled, not running → resume (claim dialog if a foreign local stack
 *     still owns the ports);
 *   - not enrolled yet      → ask: "start a local Node?"
 *
 * Enroll confirm closes this dialog *before* `start()`, so a stack-claim
 * dialog from the hook is never covered by the enroll sheet.
 *
 * "Don't ask again" flips the existing `autoStartLocalNode` setting off —
 * one flag, the one Settings already exposes. Nothing new to persist.
 *
 * Mounted in `AppLayout`, not next to the App-level PromptHosts: those also
 * render before onboarding, whose own node step already shows the shared
 * `NoNodeBanner`. Down here the question can only fire after the wizard.
 */
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "../../i18n/useTranslation";
import { useAuthStore } from "../../stores/authStore";
import { useSettingsStore } from "../../stores/settingsStore";
import { useGatewayStore } from "../../stores/gatewayStore";
import { useToast } from "../common/ToastProvider";
import { ConfirmDialog } from "../common/ConfirmDialog";
import { useStartLocalNode } from "../../hooks/useStartLocalNode";
import { log } from "../../lib/logger";
import { fetchLocalNodeStatus } from "../../lib/local-node";

export function LocalNodeLaunchPrompt() {
  const account = useAuthStore((s) => s.account);
  const gatewayMode = useSettingsStore((s) => s.gatewayMode);
  const gatewayUrl = useSettingsStore((s) => s.gatewayUrl);
  const autoStart = useSettingsStore((s) => s.autoStartLocalNode);
  const setAutoStart = useSettingsStore((s) => s.setAutoStartLocalNode);
  const status = useGatewayStore((s) => s.status);
  const { t } = useTranslation();
  const { addToast } = useToast();
  const { starting, start, conflictDialog } = useStartLocalNode();

  const [open, setOpen] = useState(false);
  const [dontRemind, setDontRemind] = useState(false);

  // Once per (account, gateway URL) per app session — switching Gateway or
  // re-logging in re-arms it, a Gateway flap does not.
  const fired = useRef<Set<string>>(new Set());

  useEffect(() => {
    if (!account || gatewayMode === "local" || !autoStart || status !== "connected") return;
    const key = `${account.user_id}|${gatewayUrl}`;
    if (fired.current.has(key)) return;
    fired.current.add(key);

    void (async () => {
      try {
        const st = await fetchLocalNodeStatus();
        if (st.running) return;
        if (!st.enrolled) {
          setOpen(true);
          return;
        }
        // Enrolled machine: resume (may open the stack-claim dialog).
        await start({ silent: true });
      } catch (e) {
        log.warn("[localNode] launch check failed:", e);
        addToast({
          type: "error",
          message: t("agentList.errorCreateLocalNode", { error: String(e) }),
        });
      }
    })();
  }, [account, gatewayMode, gatewayUrl, autoStart, status, addToast, t, start]);

  const close = () => {
    if (dontRemind) setAutoStart(false);
    setOpen(false);
  };

  const confirm = async () => {
    // Close enroll *before* start so a claim dialog is never stacked under
    // this sheet (both are z-50; enroll was rendered after conflictDialog).
    const remind = dontRemind;
    setOpen(false);
    if (await start()) {
      if (remind) setAutoStart(false);
    }
  };

  return (
    <>
      {conflictDialog}
      <ConfirmDialog
        open={open}
        title={t("agentList.createLocalNode")}
        message={t("agentList.localNodeBanner")}
        confirmLabel={starting ? t("agentHub.startLocalNodeStarting") : t("agentList.createLocalNode")}
        cancelLabel={t("common.cancel")}
        onConfirm={() => void confirm()}
        onCancel={close}
      >
        <label className="mt-3 flex cursor-pointer items-center gap-2 text-11 text-text-secondary">
          <input
            type="checkbox"
            checked={dontRemind}
            onChange={(e) => setDontRemind(e.target.checked)}
          />
          {t("agentList.localNodeDontRemind")}
        </label>
      </ConfirmDialog>
    </>
  );
}
