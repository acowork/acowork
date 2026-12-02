// SPDX-License-Identifier: Apache-2.0
// Copyright the ACowork project contributors.
//
// In-panel install prompt for Office files when the matching craft app is
// missing (doc-library preview, or any tab that slipped past the open gate).

import { useCallback, useRef, useState } from "react";
import { Loader2 } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import {
    craftAppDisplayName,
    installCraftApp,
    requiredCraftAppId,
    resolveCraftGalleryPackage,
} from "../../lib/craftOpenGate";
import {
    installErrorMessage,
    installJobPct,
    type InstallJobDto,
} from "../../lib/apps-api";
import { useLayoutStore } from "../../stores/layoutStore";
import { cn } from "../../lib/utils";

interface CraftInstallPanelProps {
    fileName: string;
    /** Called after a successful install so the parent can remount / re-pick. */
    onInstalled?: () => void;
}

export function CraftInstallPanel({ fileName, onInstalled }: CraftInstallPanelProps) {
    const { t } = useTranslation();
    const appId = requiredCraftAppId(fileName) ?? "wordcraft";
    const [appName, setAppName] = useState(() => craftAppDisplayName(appId));
    const [busy, setBusy] = useState(false);
    const [error, setError] = useState<string | null>(null);
    const [job, setJob] = useState<Pick<
        InstallJobDto,
        "phase" | "received_bytes" | "total_bytes"
    > | null>(null);
    const abortRef = useRef<AbortController | null>(null);

    const onInstall = useCallback(async () => {
        const ac = new AbortController();
        abortRef.current = ac;
        setBusy(true);
        setError(null);
        setJob(null);
        try {
            try {
                const resolved = await resolveCraftGalleryPackage(appId);
                if (resolved.app.name?.trim()) setAppName(resolved.app.name.trim());
            } catch {
                // installCraftApp re-resolves; keep the fallback name in the UI.
            }
            await installCraftApp(appId, {
                signal: ac.signal,
                onProgress: (next) =>
                    setJob({
                        phase: next.phase,
                        received_bytes: next.received_bytes,
                        total_bytes: next.total_bytes,
                    }),
            });
            useLayoutStore.getState().bumpHostedAppsEpoch();
            onInstalled?.();
        } catch (err) {
            if (err instanceof DOMException && err.name === "AbortError") return;
            setError(installErrorMessage(err));
        } finally {
            abortRef.current = null;
            setBusy(false);
            setJob(null);
        }
    }, [appId, onInstalled]);

    const onCancel = useCallback(() => {
        abortRef.current?.abort();
        setBusy(false);
        setJob(null);
    }, []);

    const pct = job ? installJobPct(job) : null;
    const phaseLabel =
        job?.phase === "download"
            ? t("extensions.downloading")
            : job?.phase === "verify"
              ? t("extensions.verifying")
              : busy
                ? t("extensions.installing")
                : null;

    return (
        <div className="flex h-full flex-col items-center justify-center gap-3 px-6 text-center">
            <p className="text-sm font-medium text-text">
                {t("fileEditor.craftInstall.panelTitle", { app: appName })}
            </p>
            <p className="max-w-sm text-xs text-text-tertiary">
                {t("fileEditor.craftInstall.panelMessage", {
                    app: appName,
                    file: fileName,
                })}
            </p>
            {error ? <p className="max-w-sm text-xs text-error-quiet">{error}</p> : null}
            {busy ? (
                <div role="status" aria-live="polite" className="w-full max-w-xs text-left">
                    <div className="flex items-center justify-between gap-2 text-[11px] text-text-tertiary">
                        <span className="inline-flex items-center gap-1">
                            <Loader2 className="h-3 w-3 animate-spin" aria-hidden />
                            {phaseLabel ?? t("fileEditor.craftInstall.installing")}
                        </span>
                        {pct !== null ? <span className="tabular-nums">{pct}%</span> : null}
                    </div>
                    <div
                        className={cn(
                            "mt-1 h-1 w-full overflow-hidden rounded-full bg-nav-surface",
                            pct === null && "animate-pulse",
                        )}
                    >
                        <div
                            className="h-full rounded-full bg-accent-strong transition-[width] duration-500 ease-out"
                            style={{ width: `${pct ?? 0}%` }}
                        />
                    </div>
                </div>
            ) : null}
            <div className="flex items-center gap-2">
                {busy ? (
                    <button
                        type="button"
                        onClick={onCancel}
                        className="rounded-md px-3 py-1.5 text-xs font-medium text-text-secondary hover:bg-[var(--color-accent)]/10"
                    >
                        {t("common.cancel")}
                    </button>
                ) : null}
                <button
                    type="button"
                    disabled={busy}
                    onClick={() => void onInstall()}
                    className="btn-accent inline-flex items-center gap-2 rounded-md px-3 py-1.5 text-xs font-medium disabled:opacity-70"
                >
                    {busy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
                    {busy
                        ? phaseLabel ?? t("fileEditor.craftInstall.installing")
                        : error
                          ? t("fileEditor.craftInstall.retry")
                          : t("fileEditor.craftInstall.confirm")}
                </button>
            </div>
        </div>
    );
}
