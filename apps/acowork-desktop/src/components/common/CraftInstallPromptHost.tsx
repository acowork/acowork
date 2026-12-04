// SPDX-License-Identifier: Apache-2.0
// Copyright the ACowork project contributors.
//
// Global host for the Office → craft-app install confirm dialog. Mounted once
// in App so workspace double-click, chat refs and markdown links share one UI.
// "Background" hides this dialog while a title-bar capsule keeps progress;
// several backgrounded sessions each get their own capsule.

import { useEffect, useRef } from "react";
import { Loader2 } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { useCraftInstallPromptStore } from "../../stores/craftInstallPromptStore";
import { useEscapeClose } from "../../hooks/useEscapeClose";
import { installJobPct } from "../../lib/apps-api";
import { cn } from "../../lib/utils";

export function CraftInstallPromptHost() {
    const { t } = useTranslation();
    const dialogId = useCraftInstallPromptStore((s) => s.dialogId);
    const session = useCraftInstallPromptStore((s) =>
        s.dialogId ? s.sessions[s.dialogId] ?? null : null,
    );
    const accept = useCraftInstallPromptStore((s) => s.accept);
    const background = useCraftInstallPromptStore((s) => s.background);
    const cancel = useCraftInstallPromptStore((s) => s.cancel);
    const cancelRef = useRef<HTMLButtonElement>(null);

    const open = !!dialogId && !!session;
    const installing = session?.installing ?? false;
    const error = session?.error ?? null;

    useEffect(() => {
        if (!open) return;
        cancelRef.current?.focus();
    }, [open, dialogId]);

    // Escape parks an in-flight install; on failure leave the dialog up
    // (Escape must not mean Retry). Idle confirm → cancel.
    useEscapeClose(open, () => {
        if (!dialogId) return;
        if (installing) background(dialogId);
        else if (!error) cancel(dialogId);
    });

    if (!open || !session || !dialogId) return null;

    const appName = session.info.appName;
    const purpose = session.info.purpose ?? "craft";
    const title =
        purpose === "ui"
            ? t("extensions.uiInstallNeededTitle")
            : t("fileEditor.craftInstall.title", { app: appName });
    const message = error
        ? error
        : purpose === "ui"
          ? t("extensions.uiInstallNeededMessage", { app: appName })
          : t("fileEditor.craftInstall.message", {
                app: appName,
                file: session.info.fileName,
            });
    const confirmLabel = installing
        ? jobPhaseLabel(session.job?.phase, t)
        : error
          ? t("fileEditor.craftInstall.retry")
          : t("fileEditor.craftInstall.confirm");
    const pct = session.job ? installJobPct(session.job) : null;
    const showBackground = purpose !== "ui" || installing || !!error;

    return (
        <div className="fixed inset-0 z-50 flex items-center justify-center">
            <div
                className="absolute inset-0 bg-modal-overlay"
                onClick={() => {
                    if (installing) background(dialogId);
                    else if (!error) cancel(dialogId);
                }}
            />
            <div
                className={cn(
                    "relative z-10 flex flex-col rounded-md border border-border-outer bg-modal-surface shadow-xl",
                    purpose === "ui"
                        ? "w-[min(36rem,calc(100vw-2rem))]"
                        : "w-full max-w-sm",
                )}
                role="alertdialog"
                aria-modal="true"
                aria-labelledby="craft-install-title"
                aria-describedby="craft-install-desc"
            >
                <h3
                    id="craft-install-title"
                    className="flex items-center border-b border-border-divider px-5 py-3 min-h-[var(--ui-dialog-zone-h)] text-sm font-semibold text-text"
                >
                    {title}
                </h3>
                <div id="craft-install-desc" className="flex flex-col gap-3 px-5 py-4">
                    <p
                        className={cn(
                            "text-xs",
                            error ? "text-error-quiet" : "text-text-tertiary",
                        )}
                    >
                        {message}
                    </p>
                    {installing ? (
                        <div role="status" aria-live="polite" className="w-full">
                            <div className="flex items-center justify-between gap-2 text-[11px] text-text-tertiary">
                                <span className="inline-flex items-center gap-1">
                                    <Loader2
                                        className="h-3 w-3 animate-spin"
                                        aria-hidden="true"
                                    />
                                    {jobPhaseLabel(session.job?.phase, t)}
                                </span>
                                {pct !== null ? (
                                    <span className="tabular-nums">{pct}%</span>
                                ) : null}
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
                </div>
                <div className="flex items-center justify-end gap-2 border-t border-border-divider px-5 min-h-[var(--ui-dialog-zone-h)]">
                    <button
                        ref={cancelRef}
                        type="button"
                        onClick={() => cancel(dialogId)}
                        className="rounded-md px-3 py-1.5 text-xs font-medium text-text-secondary hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
                    >
                        {t("common.cancel")}
                    </button>
                    {showBackground ? (
                        <button
                            type="button"
                            onClick={() => background(dialogId)}
                            className="rounded-md px-3 py-1.5 text-xs font-medium text-text-secondary hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
                        >
                            {t("fileEditor.craftInstall.background")}
                        </button>
                    ) : null}
                    {purpose === "ui" && !installing ? (
                        <>
                            {/* Short labels — title already says "Install interface". */}
                            <button
                                type="button"
                                title={t("extensions.installUiLocalHint")}
                                onClick={() => accept(dialogId, "local")}
                                className={cn(
                                    "inline-flex h-8 shrink-0 items-center whitespace-nowrap rounded-md px-3 text-xs font-medium",
                                    session.info.galleryPackageAvailable
                                        ? "btn-solid"
                                        : "btn-accent",
                                )}
                            >
                                {t("extensions.installLocal")}
                            </button>
                            {session.info.galleryPackageAvailable ? (
                                <button
                                    type="button"
                                    onClick={() => accept(dialogId, "gallery")}
                                    className="inline-flex h-8 shrink-0 items-center whitespace-nowrap rounded-md px-3 text-xs font-medium btn-accent"
                                >
                                    {error
                                        ? t("extensions.uiInstallRetry")
                                        : t("extensions.installUiGallery")}
                                </button>
                            ) : null}
                        </>
                    ) : (
                        <button
                            type="button"
                            disabled={installing}
                            onClick={() => accept(dialogId)}
                            className={cn(
                                "inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium btn-accent",
                                installing && "opacity-70",
                            )}
                        >
                            {installing ? (
                                <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden />
                            ) : null}
                            {confirmLabel}
                        </button>
                    )}
                </div>
            </div>
        </div>
    );
}

export function jobPhaseLabel(
    phase: string | undefined,
    t: (key: string) => string,
): string {
    if (phase === "download") return t("extensions.downloading");
    if (phase === "verify") return t("extensions.verifying");
    if (phase === "install" || phase === "start") return t("extensions.installing");
    return t("fileEditor.craftInstall.installing");
}
