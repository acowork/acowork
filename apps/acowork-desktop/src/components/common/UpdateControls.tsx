// SPDX-License-Identifier: Apache-2.0
// Copyright the ACowork project contributors.
//
// The two widgets every "an update is available" row is built from: the tag
// that names the target version, and the button that asks for the upgrade.
//
// Shared by the About panel (this Gateway host) and a node's settings dialog
// (that machine). Both read their verdict from `updatesStore`; neither decides
// anything about versions here.

import { useCallback } from "react";
import { useTranslation } from "../../i18n/useTranslation";
import { useUpdatesStore } from "../../stores/updatesStore";
import { InstallProgress } from "../apps/InstallProgress";

/** "Update available" tag. The verdict came from `GET /api/updates`. */
export function UpdateBadge({ version }: { version: string }) {
  const { t } = useTranslation();
  return (
    <span className="rounded bg-warning-surface-hover px-2 py-1 text-xs text-warning-quiet">
      {t("settings.updateAvailable", { version })}
    </span>
  );
}

/**
 * "Update now" for a Gateway or node row (RELEASING.md §4).
 *
 * The verdict and the target both came from `GET /api/updates` — this button
 * only sends the apply request and renders what the Gateway answered. Nothing
 * restarts here: the replaced binaries take effect when the process restarts,
 * so the success text says exactly that instead of implying the upgrade is
 * live.
 *
 * The phase lives in `updatesStore`, not in this component: closing the
 * settings dialog mid-upgrade must not make the row forget that a tarball is
 * still being unpacked.
 *
 * While the host apply is running the Gateway reports a job, and the row draws
 * the same bar as an app install — a download with a real byte count, then an
 * indeterminate install. A node has no progress channel and keeps the button.
 *
 * Who may press it is the Gateway's answer, not this component's: the host
 * route is behind the admin write gate, a node's is behind that node's manage
 * list, and a 403 comes back as the error text below.
 */
export function UpdateApplyButton({ nodeId }: { nodeId?: string }) {
  const { t } = useTranslation();
  const applyState = useUpdatesStore((s) => s.applies[nodeId ?? "gateway"]);
  const applyUpdate = useUpdatesStore((s) => s.applyUpdate);
  const busy = applyState?.phase === "applying";
  const error = applyState?.phase === "error" ? (applyState.error ?? "") : "";
  const job = busy ? applyState?.job : undefined;

  const apply = useCallback(() => applyUpdate(nodeId), [applyUpdate, nodeId]);

  if (applyState?.phase === "done") {
    return <span className="text-xs text-text-tertiary">{t("settings.updateRestartRequired")}</span>;
  }
  return (
    <span className="inline-flex items-center gap-1">
      {job ? (
        // The job bar says everything the disabled button said and more, so it
        // takes the button's place rather than doubling it.
        <span className="w-40">
          <InstallProgress job={job} />
        </span>
      ) : (
        <button
          type="button"
          onClick={(e) => {
            // The row toggles on click; an upgrade click is not a row toggle.
            e.stopPropagation();
            void apply();
          }}
          disabled={busy}
          // The same size as every other button in a settings row
          // (`px-3 py-[var(--ui-btn-py)] text-xs`) — a control a user is meant
          // to press must not read as a footnote.
          className="rounded btn-solid px-3 py-[var(--ui-btn-py)] text-xs font-medium disabled:opacity-50"
        >
          {busy ? t("settings.updating") : t("settings.updateNow")}
        </button>
      )}
      {error && <span className="text-xs text-danger-text">{error}</span>}
    </span>
  );
}
