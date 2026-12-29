/**
 * Vendor CLI missing / PATH-broken capsule (design 40 install UX).
 *
 * Adsorbed above the composer shell — own raised capsule, never nested
 * inside the input. Same chrome as ExternalLoginCard.
 */

import { useState } from "react";
import { X } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import type { ExternalInstallReport } from "../../lib/externalUi";
import type { ExternalLoginHost } from "./ExternalLoginCard";

/** Shared adsorbed-capsule face (matches composer elevation, own radius).
 *  Capped and centred: the composer column is table-wide, an uncapped capsule
 *  strands the copy on the left and the dismiss X a screen away on the right. */
export const EXTERNAL_STATUS_CAPSULE_CN =
  "mx-auto flex w-full max-w-[560px] items-start gap-2 rounded-[18px] bg-chat-input-top card-lift px-3 py-2";

export const EXTERNAL_STATUS_ACTION_CN =
  "shrink-0 rounded-full border border-border-outer bg-surface px-2.5 py-0.5 text-[length:var(--ui-text-chrome)] text-text-primary transition-colors hover:bg-surface-hover disabled:opacity-50";

export interface ExternalInstallCardProps {
  engineKind?: string;
  install: ExternalInstallReport | null;
  host?: ExternalLoginHost;
  nodeLabel?: string | null;
  busy?: boolean;
  onInstall?: () => void | Promise<void>;
  onRepairPath?: () => void | Promise<void>;
  onDismiss?: () => void;
}

export function ExternalInstallCard({
  engineKind,
  install,
  host = "unknown",
  nodeLabel,
  busy = false,
  onInstall,
  onRepairPath,
  onDismiss,
}: ExternalInstallCardProps) {
  const { t } = useTranslation();
  const [localBusy, setLocalBusy] = useState(false);
  const pending = busy || localBusy;

  const engineLabel = engineKind
    ? engineKind.replace(/^external\./, "")
    : null;

  const missing =
    !install ||
    install.state === "missing" ||
    install.state === "below_minimum";
  const canInstall = Boolean(install?.can_install && onInstall);
  const canRepair = Boolean(install?.can_repair_path && onRepairPath);
  const remote = host === "remote";
  const node = nodeLabel || t("external.login.nodeFallback");
  const root = install?.install_root ?? "acowork-vendor-cli";

  const title = missing
    ? t("external.install.titleMissing")
    : t("external.install.titlePath");

  let hint: string;
  if (missing) {
    if (install?.can_install) {
      hint = remote
        ? t("external.install.hintInstallRemote", { root, node })
        : t("external.install.hintInstall", { root });
    } else {
      hint = remote
        ? t("external.install.hintManualRemote", { node })
        : t("external.install.hintManual");
    }
  } else {
    hint = remote
      ? t("external.install.hintPathRemote", { node })
      : t("external.install.hintPath");
  }

  const run = async (fn?: () => void | Promise<void>) => {
    if (!fn || pending) return;
    setLocalBusy(true);
    try {
      await fn();
    } finally {
      setLocalBusy(false);
    }
  };

  return (
    <div
      className={cn(EXTERNAL_STATUS_CAPSULE_CN, "mb-2")}
      role="status"
      data-testid="external-install-card"
    >
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
          <span className="text-[length:var(--ui-text-chrome)] font-medium text-text-primary">
            {title}
          </span>
          {engineLabel ? (
            <span className="text-10 text-text-tertiary">{engineLabel}</span>
          ) : null}
          {remote && nodeLabel ? (
            <span className="text-10 text-text-tertiary">{nodeLabel}</span>
          ) : null}
        </div>
        <p className="mt-0.5 break-words text-[length:var(--ui-text-chrome)] leading-snug text-text-tertiary">
          {hint}
        </p>
        {install?.detail ? (
          <p className="mt-0.5 truncate text-10 leading-snug text-text-tertiary/80">
            {install.detail}
          </p>
        ) : null}
        {(canInstall || canRepair) && (
          <div className="mt-1.5 flex flex-wrap justify-end gap-1.5">
            {canInstall ? (
              <button
                type="button"
                disabled={pending}
                className={EXTERNAL_STATUS_ACTION_CN}
                onClick={() => void run(onInstall)}
              >
                {pending
                  ? t("external.install.working")
                  : t("external.install.actionInstall")}
              </button>
            ) : null}
            {canRepair ? (
              <button
                type="button"
                disabled={pending}
                className={EXTERNAL_STATUS_ACTION_CN}
                onClick={() => void run(onRepairPath)}
              >
                {pending
                  ? t("external.install.working")
                  : t("external.install.actionPath")}
              </button>
            ) : null}
          </div>
        )}
      </div>
      {onDismiss ? (
        <button
          type="button"
          className="mt-0.5 inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-full text-text-tertiary transition-colors hover:bg-surface-hover hover:text-text-secondary"
          onClick={onDismiss}
          aria-label={t("external.install.dismiss")}
          title={t("external.install.dismiss")}
        >
          <X size={12} />
        </button>
      ) : null}
    </div>
  );
}
