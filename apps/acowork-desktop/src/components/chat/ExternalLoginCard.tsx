/**
 * Vendor-login capsule for `external_vendor_auth` (design 40 §6 / G4).
 *
 * Adsorbed above the composer shell — own raised capsule, never nested
 * inside the input. Same chrome as ExternalInstallCard.
 * Local Node: optional one-click CLI launch. Remote Node: copyable command
 * + “I’ve signed in” refresh — never silent.
 */

import { useState } from "react";
import { X } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import type { ExternalLoginGuide } from "../../lib/externalUi";
import {
  EXTERNAL_STATUS_ACTION_CN,
  EXTERNAL_STATUS_CAPSULE_CN,
} from "./ExternalInstallCard";

export type ExternalLoginHost = "local" | "remote" | "unknown";

export interface ExternalLoginCardProps {
  engineKind?: string;
  /** i18n key from Profile `account.login_hint_i18n`; falls back to generic copy. */
  loginHintI18n?: string | null;
  login?: ExternalLoginGuide | null;
  /** Whether the Agent’s Node is this Desktop’s local node. */
  host?: ExternalLoginHost;
  /** Remote node display name (hostname / node_name). */
  nodeLabel?: string | null;
  busy?: boolean;
  onLaunchLogin?: () => void | Promise<void>;
  onRefresh?: () => void | Promise<void>;
  onDismiss?: () => void;
}

export function ExternalLoginCard({
  engineKind,
  loginHintI18n,
  login,
  host = "unknown",
  nodeLabel,
  busy = false,
  onLaunchLogin,
  onRefresh,
  onDismiss,
}: ExternalLoginCardProps) {
  const { t } = useTranslation();
  const [localBusy, setLocalBusy] = useState(false);
  const [copied, setCopied] = useState(false);
  const pending = busy || localBusy;

  const engineLabel = engineKind
    ? engineKind.replace(/^external\./, "")
    : null;

  const mode = login?.mode ?? "manual";
  const command = login?.command?.trim() || null;
  const envVar = login?.env_var?.trim() || null;
  const remote = host === "remote";
  const canLaunch =
    !remote && Boolean(login?.can_launch && onLaunchLogin && mode === "cli");

  const vendorHint = loginHintI18n
    ? t(loginHintI18n, {
        defaultValue: t("external.login.genericHint"),
      })
    : t("external.login.genericHint");

  let hint: string;
  if (mode === "env_key" && envVar) {
    hint = remote
      ? t("external.login.hintEnvRemote", {
          env: envVar,
          node: nodeLabel || t("external.login.nodeFallback"),
        })
      : t("external.login.hintEnvLocal", { env: envVar });
  } else if (remote) {
    hint = t("external.login.hintRemote", {
      node: nodeLabel || t("external.login.nodeFallback"),
    });
  } else if (canLaunch) {
    hint = t("external.login.hintLocalLaunch");
  } else {
    hint = vendorHint;
  }

  const copyText =
    mode === "env_key" && envVar
      ? envVar
      : command;

  const run = async (fn?: () => void | Promise<void>) => {
    if (!fn || pending) return;
    setLocalBusy(true);
    try {
      await fn();
    } finally {
      setLocalBusy(false);
    }
  };

  const copyCommand = async () => {
    if (!copyText) return;
    try {
      await navigator.clipboard.writeText(copyText);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      // clipboard may be denied — leave button idle
    }
  };

  return (
    <div
      className={cn(EXTERNAL_STATUS_CAPSULE_CN, "mb-2")}
      role="status"
      data-testid="external-login-card"
    >
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
          <span className="text-[length:var(--ui-text-chrome)] font-medium text-text-primary">
            {t("external.login.title")}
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
        {command && (remote || !canLaunch) ? (
          <p className="mt-0.5 truncate font-mono text-10 leading-snug text-text-tertiary/80">
            {command}
          </p>
        ) : null}
        {login?.detail && mode !== "env_key" ? (
          <p className="mt-0.5 truncate text-10 leading-snug text-text-tertiary/80">
            {login.detail}
          </p>
        ) : null}
        <div className="mt-1.5 flex flex-wrap justify-end gap-1.5">
          {canLaunch ? (
            <button
              type="button"
              disabled={pending}
              className={EXTERNAL_STATUS_ACTION_CN}
              onClick={() => void run(onLaunchLogin)}
            >
              {pending
                ? t("external.login.working")
                : t("external.login.actionLaunch")}
            </button>
          ) : null}
          {copyText && (remote || mode === "env_key" || !canLaunch) ? (
            <button
              type="button"
              className={EXTERNAL_STATUS_ACTION_CN}
              onClick={() => void copyCommand()}
            >
              {copied
                ? t("external.login.copied")
                : mode === "env_key"
                  ? t("external.login.actionCopyEnv")
                  : t("external.login.actionCopy")}
            </button>
          ) : null}
          {onRefresh ? (
            <button
              type="button"
              disabled={pending}
              className={EXTERNAL_STATUS_ACTION_CN}
              onClick={() => void run(onRefresh)}
            >
              {t("external.login.actionRefresh")}
            </button>
          ) : null}
        </div>
      </div>
      {onDismiss ? (
        <button
          type="button"
          className="mt-0.5 inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-full text-text-tertiary transition-colors hover:bg-surface-hover hover:text-text-secondary"
          onClick={onDismiss}
          aria-label={t("external.login.dismiss")}
          title={t("external.login.dismiss")}
        >
          <X size={12} />
        </button>
      ) : null}
    </div>
  );
}
