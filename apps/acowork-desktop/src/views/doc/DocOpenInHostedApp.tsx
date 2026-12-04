/**
 * DOC imported craft-file → left-nav hosted canvas (single-doc replace).
 * Stays out of the doc pane's own iframe so chat/workspace previews are untouched.
 *
 * Auto-nav latch (session): workspace remount must not steal focus again.
 * Docs (`dismissDocSelection`): clear the open doc as soon as handoff starts so
 * the folder listing stays put — and a later click of the same file still
 * focuses / re-opens the app (latch must not become a no-op).
 */
import { useEffect, useRef, useState } from "react";
import { Loader2 } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import type { AppDto } from "../../lib/apps-api";
import type { DocEntryRef } from "../../lib/docEntry";
import { docFileRef } from "../../lib/docFileBlob";
import { openHostedAppGuarded } from "../../lib/ensureAppUi";
import { useDocEditorStore } from "../../stores/doc/editorStore";
import { useHostedAppDocumentStore } from "../../stores/hostedAppDocumentStore";
import { useWorkspaceFileBlob } from "../../hooks/useWorkspaceFileBlob";
import { ConfirmDialog } from "../../components/common/ConfirmDialog";

export function DocOpenInHostedApp({
    app,
    entry,
    dismissDocSelection = false,
}: {
    app: AppDto;
    entry: DocEntryRef;
    /** Docs panel: leave the directory listing after handoff (no placeholder). */
    dismissDocSelection?: boolean;
}) {
    const { t } = useTranslation();
    const file = docFileRef(entry);
    const blobState = useWorkspaceFileBlob(file, { mode: "blob" });
    const needsReplaceConfirm = useHostedAppDocumentStore((s) => s.needsReplaceConfirm);
    const wasAutoNavDone = useHostedAppDocumentStore((s) => s.wasAutoNavDone);
    const markAutoNavDone = useHostedAppDocumentStore((s) => s.markAutoNavDone);
    const setDocument = useHostedAppDocumentStore((s) => s.setDocument);
    const handoff = useHostedAppDocumentStore((s) => s.byAppId[app.id] ?? null);
    const [confirmOpen, setConfirmOpen] = useState(false);
    const [error, setError] = useState<string | null>(null);
    const [phase, setPhase] = useState<"loading" | "ready" | "kept" | "error">("loading");
    const pendingBytes = useRef<Uint8Array | null>(null);
    /** Same-mount dedupe only — cross-remount uses store `autoNavDoneKeys`. */
    const ranForDoc = useRef<string | null>(null);

    const leaveDirectory = () => {
        if (dismissDocSelection) {
            useDocEditorStore.getState().closeDoc();
        }
    };

    const pushAndOpen = async (bytes: Uint8Array) => {
        setDocument({
            appId: app.id,
            key: entry.docId,
            name: file.fileName,
            bytes,
            binding: { docId: entry.docId, fileName: file.fileName },
        });
        markAutoNavDone(app.id, entry.docId);
        setError(null);
        // Clear Docs selection before switching view so a remount cannot bounce
        // back through this pane while openHostedAppGuarded is in flight.
        leaveDirectory();
        try {
            await openHostedAppGuarded(app);
            setPhase("ready");
        } catch (e) {
            setError(e instanceof Error ? e.message : String(e));
            setPhase("error");
        }
    };

    /** Focus app if handoff still live; otherwise re-push bytes. */
    const showOrReopen = () => {
        if (handoff?.key === entry.docId) {
            leaveDirectory();
            void openHostedAppGuarded(app);
            return;
        }
        if (!blobState.blob) return;
        void blobState.blob.arrayBuffer().then((buf) => {
            void pushAndOpen(new Uint8Array(buf));
        });
    };

    useEffect(() => {
        ranForDoc.current = null;
        setPhase("loading");
        setConfirmOpen(false);
        setError(null);
        pendingBytes.current = null;
    }, [entry.docId, app.id]);

    useEffect(() => {
        if (!blobState.blob) return;
        if (ranForDoc.current === entry.docId) return;

        // Already auto-nav'd this session.
        if (wasAutoNavDone(app.id, entry.docId)) {
            ranForDoc.current = entry.docId;
            if (dismissDocSelection) {
                // Docs re-click (selection was cleared after the first open) —
                // still open/focus the app. Do not no-op + closeDoc only.
                showOrReopen();
                return;
            }
            // Workspace preview: keep the placeholder, do not steal focus.
            setPhase("ready");
            return;
        }

        let cancelled = false;
        void blobState.blob.arrayBuffer().then((buf) => {
            if (cancelled) return;
            ranForDoc.current = entry.docId;
            const bytes = new Uint8Array(buf);
            if (needsReplaceConfirm(app.id, entry.docId)) {
                pendingBytes.current = bytes;
                setConfirmOpen(true);
                return;
            }
            void pushAndOpen(bytes);
        });
        return () => {
            cancelled = true;
        };
        // eslint-disable-next-line react-hooks/exhaustive-deps -- open once per doc/blob
    }, [entry.docId, blobState.blob, app.id, dismissDocSelection]);

    const appName = app.nav_label || app.name || app.id;

    if (blobState.error) {
        return (
            <div className="flex h-full items-center justify-center p-4 text-xs text-error-quiet">
                {blobState.error}
            </div>
        );
    }

    // Docs: after handoff we closeDoc — nothing to show while unmounting.
    // Keep loading + confirm + error only.
    const hidePlaceholder = dismissDocSelection && (phase === "ready" || phase === "kept");

    return (
        <>
            {!hidePlaceholder ? (
                <div className="flex h-full flex-col items-center justify-center gap-3 p-6 text-xs text-text-tertiary">
                    {phase === "loading" && !confirmOpen ? (
                        <>
                            <Loader2 className="h-5 w-5 animate-spin" aria-hidden />
                            <span>{t("common.loading")}</span>
                        </>
                    ) : null}
                    {phase === "error" ? (
                        <>
                            <span className="text-error-quiet">{error}</span>
                            <button
                                type="button"
                                className="rounded-md btn-accent px-3 py-1.5 text-xs text-white"
                                onClick={showOrReopen}
                            >
                                {t("extensions.open")}
                            </button>
                        </>
                    ) : null}
                    {phase === "ready" ? (
                        <>
                            <span className="max-w-sm text-center">
                                {t("doc.openedInHostedApp", { app: appName, file: file.fileName })}
                            </span>
                            <button
                                type="button"
                                className="rounded-md btn-accent px-3 py-1.5 text-xs text-white"
                                onClick={showOrReopen}
                            >
                                {t("doc.showHostedApp", { app: appName })}
                            </button>
                        </>
                    ) : null}
                    {phase === "kept" ? (
                        <>
                            <span className="max-w-sm text-center">
                                {t("doc.keptPreviousInHostedApp", { app: appName })}
                            </span>
                            <button
                                type="button"
                                className="rounded-md btn-accent px-3 py-1.5 text-xs text-white"
                                onClick={() => void openHostedAppGuarded(app)}
                            >
                                {t("doc.showHostedApp", { app: appName })}
                            </button>
                        </>
                    ) : null}
                </div>
            ) : null}
            <ConfirmDialog
                open={confirmOpen}
                title={t("doc.discardTitle")}
                message={t("doc.discardSwitchMsg")}
                confirmLabel={t("doc.discard")}
                destructive
                onCancel={() => {
                    setConfirmOpen(false);
                    pendingBytes.current = null;
                    markAutoNavDone(app.id, entry.docId);
                    setPhase("kept");
                    setError(null);
                    leaveDirectory();
                }}
                onConfirm={() => {
                    setConfirmOpen(false);
                    const bytes = pendingBytes.current;
                    pendingBytes.current = null;
                    if (bytes) void pushAndOpen(bytes);
                }}
            />
        </>
    );
}
