/**
 * "Start this machine's local Node" — the one shared interaction.
 *
 * Four surfaces offer it (the launch dialog, the AgentList `+` menu, the
 * agent-library empty state, the onboarding node step) and all four want
 * the same thing: spawn once, say what happened, reconcile the node list.
 * The copies used to differ only in wording and toast tone; they now differ
 * not at all, so the copy lives here too (and the caller decides what its
 * own UI does afterwards — the dialog closes, the menu just toasts).
 *
 * `start()` resolves `true` only when a node is (now) running — a failed
 * spawn is `false`, so a caller that closes a dialog on success is not
 * fooled by a no-op.
 */
import { useCallback, useState } from "react";
import { useTranslation } from "../i18n/useTranslation";
import { useToast } from "../components/common/ToastProvider";
import { useAgentStore } from "../stores/agentStore";
import { log } from "../lib/logger";
import { createLocalNode } from "../lib/local-node";

export function useStartLocalNode(): {
  starting: boolean;
  start: () => Promise<boolean>;
} {
  const { t } = useTranslation();
  const { addToast } = useToast();
  const [starting, setStarting] = useState(false);

  const start = useCallback(async () => {
    if (starting) return false;
    setStarting(true);
    try {
      const res = await createLocalNode();
      if (res.already_running) {
        addToast({ type: "info", message: t("agentList.localNodeAlreadyRunning") });
      } else {
        addToast({
          type: "success",
          message: res.was_enrolled
            ? t("agentList.localNodeStarted")
            : t("agentList.localNodeCreated"),
        });
      }
      // One immediate reconcile; later topology changes arrive through the
      // bootstrap-driven node refetch. A refresh failure is NOT a start
      // failure — log it, never toast it.
      await useAgentStore
        .getState()
        .fetchNodes()
        .catch((e) => log.warn("[localNode] node list refresh failed:", e));
      return true;
    } catch (e) {
      addToast({
        type: "error",
        message: t("agentList.errorCreateLocalNode", { error: String(e) }),
      });
      return false;
    } finally {
      setStarting(false);
    }
  }, [starting, addToast, t]);

  return { starting, start };
}
