/**
 * "Start this machine's local Node" — the one shared interaction.
 *
 * Four surfaces offer it (the launch dialog, the AgentList `+` menu, the
 * agent-library empty state, the onboarding node step) and all four want
 * the same thing: spawn once, say what happened, reconcile the node list.
 *
 * When a foreign local Gateway/Node stack still owns this machine, `start`
 * opens a claim dialog (rendered via `conflictDialog`) before stopping that
 * stack and spawning. Callers MUST render `{conflictDialog}` in their tree.
 */
import { useCallback, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "../i18n/useTranslation";
import { useToast } from "../components/common/ToastProvider";
import { ConfirmDialog } from "../components/common/ConfirmDialog";
import { useAgentStore } from "../stores/agentStore";
import { log } from "../lib/logger";
import {
  createLocalNode,
  isLocalStackOccupiedError,
  probeLocalGatewayStack,
  stopLocalGatewayStack,
} from "../lib/local-node";

export function useStartLocalNode(): {
  starting: boolean;
  start: (opts?: { silent?: boolean }) => Promise<boolean>;
  conflictDialog: ReactNode;
} {
  const { t } = useTranslation();
  const { addToast } = useToast();
  const [starting, setStarting] = useState(false);
  const [conflictOpen, setConflictOpen] = useState(false);
  const conflictWaiter = useRef<((ok: boolean) => void) | null>(null);

  const askToClaimStack = useCallback((): Promise<boolean> => {
    return new Promise((resolve) => {
      conflictWaiter.current = resolve;
      setConflictOpen(true);
    });
  }, []);

  const resolveConflict = useCallback((ok: boolean) => {
    const waiter = conflictWaiter.current;
    conflictWaiter.current = null;
    setConflictOpen(false);
    waiter?.(ok);
  }, []);

  const start = useCallback(
    async (opts: { silent?: boolean } = {}) => {
      if (starting) return false;
      setStarting(true);
      try {
        let probe;
        try {
          probe = await probeLocalGatewayStack();
        } catch (e) {
          log.warn("[localNode] stack probe failed:", e);
          probe = { occupied: false };
        }
        if (probe.occupied) {
          const approved = await askToClaimStack();
          if (!approved) {
            addToast({
              type: "info",
              message: t("agentList.localStackClaimCancelled"),
            });
            return false;
          }
          await stopLocalGatewayStack();
        }

        const res = await createLocalNode({ silent: opts.silent });
        if (res.skipped_not_enrolled) return false;
        if (res.already_running) {
          addToast({ type: "info", message: t("agentList.localNodeAlreadyRunning") });
        } else if (!opts.silent) {
          addToast({
            type: "success",
            message: res.was_enrolled
              ? t("agentList.localNodeStarted")
              : t("agentList.localNodeCreated"),
          });
        } else {
          log.info("[localNode] resumed local node", { pid: res.pid });
        }
        await useAgentStore
          .getState()
          .fetchNodes()
          .catch((e) => log.warn("[localNode] node list refresh failed:", e));
        return true;
      } catch (e) {
        // Race: probe said clear, then create saw occupied — ask once more.
        if (isLocalStackOccupiedError(e)) {
          const approved = await askToClaimStack();
          if (!approved) {
            addToast({
              type: "info",
              message: t("agentList.localStackClaimCancelled"),
            });
            return false;
          }
          try {
            await stopLocalGatewayStack();
            const res = await createLocalNode({ silent: opts.silent });
            if (res.skipped_not_enrolled) return false;
            if (!opts.silent) {
              addToast({
                type: "success",
                message: res.was_enrolled
                  ? t("agentList.localNodeStarted")
                  : t("agentList.localNodeCreated"),
              });
            }
            await useAgentStore
              .getState()
              .fetchNodes()
              .catch((err) => log.warn("[localNode] node list refresh failed:", err));
            return true;
          } catch (retryErr) {
            addToast({
              type: "error",
              message: t("agentList.errorCreateLocalNode", { error: String(retryErr) }),
            });
            return false;
          }
        }
        addToast({
          type: "error",
          message: t("agentList.errorCreateLocalNode", { error: String(e) }),
        });
        return false;
      } finally {
        setStarting(false);
      }
    },
    [starting, addToast, t, askToClaimStack],
  );

  const conflictDialog = (
    <ConfirmDialog
      open={conflictOpen}
      title={t("agentList.localStackClaimTitle")}
      message={t("agentList.localStackClaimMessage")}
      confirmLabel={t("agentList.localStackClaimConfirm")}
      cancelLabel={t("common.cancel")}
      destructive
      onConfirm={() => resolveConflict(true)}
      onCancel={() => resolveConflict(false)}
    />
  );

  return { starting, start, conflictDialog };
}
