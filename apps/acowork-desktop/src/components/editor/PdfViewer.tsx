/**
 * PdfViewer — workspace PDF preview, rendered by us.
 *
 * The bytes come from the Gateway raw route (already authorised through the
 * fetch interceptor) and are drawn by `PdfColumnViewer`: one continuous
 * column of pdf.js pages, our own toolbar, our own typography. It used to
 * be an `<iframe>` of the WebView's built-in viewer, which cost more than
 * it saved — that chrome is not our DOM (its 15 px UI can never match the
 * app's 11 px one), its page / zoom / scroll offset cannot be read back,
 * and framing a region therefore needed a SECOND renderer whose arrival
 * threw away where the user was looking. One surface now answers both,
 * and `framing` is a prop rather than a mode switch.
 *
 * The two "show the agent this file" entries are what the rest of this
 * component is about. Both need the PDF *bytes*, and this component reads
 * them once, up front: the preview needs them too now, so there is no
 * "only when the user asks" path left to optimise. Sending the whole
 * document hands the file to the panel's callback and needs no renderer
 * at all — the agent is being given the file, not a picture of it.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { Crop, Loader2, MessageSquarePlus, X } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { log } from "../../lib/logger";
import { useWorkspaceFileBlob } from "../../hooks/useWorkspaceFileBlob";
import { DocumentViewerFrame, type ViewerFileProps } from "./DocumentViewerFrame";
import { PdfColumnViewer } from "./PdfColumnViewer";

export type PdfViewerProps = ViewerFileProps & PdfChatProps;

/**
 * The chat hand-off a PDF surface takes, all three parts supplied by the
 * panel that mounted it (see `FileEditorPanel`'s `docChat`).
 *
 * Every entry is optional on purpose: a viewer mounted somewhere without a
 * composer to feed must not offer a button that goes nowhere, so the presence
 * of the callback IS the affordance's gate. The byte check in `PdfViewer`
 * covers the other half.
 */
export interface PdfChatProps {
    /** Tooltip while the hand-off is unavailable, `null` when it is live.
     *  Owned by the panel: one rule, so the three "Add to Chat" entries in
     *  the editor (image region, PDF region, PDF document) can never
     *  disagree about whether the session can take anything. */
    addToChatDisabledTitle?: string | null;
    /** A cropped page region as PNG, plus which page it came from. */
    onAddRegionToChat?: (file: File, info: { page: number }) => void;
    /** The whole PDF as a file attachment. Deliberately no page count: the
     *  viewer would have to load the PDF engine to produce one, and an
     *  attachment must not depend on a renderer the user is not asking for. */
    onAddDocumentToChat?: (file: File) => void;
}

/** Attachment name: the tab's stem, always re-typed to `.pdf`. */
export function pdfAttachmentName(fileName: string): string {
    return `${fileName.replace(/\.[^./\\]+$/, "") || fileName}.pdf`;
}

export default function PdfViewer(props: PdfViewerProps) {
    const { t } = useTranslation();
    const state = useWorkspaceFileBlob(
        { agentId: props.agentId, workspaceId: props.workspaceId, relPath: props.relPath },
        { mode: "url", reloadSeq: props.previewSeq },
    );

    const [picking, setPicking] = useState(false);
    /** The PDF the column draws. Read once per source and kept in a ref,
     *  because the column re-opens its document whenever the array identity
     *  changes — so the value has to be stable across renders. */
    const bytesRef = useRef<Uint8Array | null>(null);
    // Version ticks only when the array behind the ref changes, so the column
    // remounts (and re-opens) exactly once per new document while the bytes
    // stay out of state — React's dev perf track walks a Uint8Array index by
    // index, which on a 30 MB PDF froze the tab.
    const [bytesVersion, setBytesVersion] = useState(0);
    /** The read settled with nothing in hand. Distinct from `bytes === null`
     *  (still reading) because the body has to say which of the two it is: a
     *  spinner that never ends is how a dead document gets presented. */
    const [readFailed, setReadFailed] = useState(false);
    const [readKey, setReadKey] = useState(0);

    const feedBlob = state.blob;
    const feedUrl = state.blobUrl;
    const readBytes = useCallback(async (): Promise<Uint8Array | null> => {
        if (feedBlob) return new Uint8Array(await feedBlob.arrayBuffer());
        if (feedUrl) {
            const response = await fetch(feedUrl);
            return new Uint8Array(await response.arrayBuffer());
        }
        return null;
    }, [feedBlob, feedUrl]);

    // Framing is a prop on the surface that is already showing the document, so
    // entering it cannot move the user: no read, no remount, no second renderer.
    const startPicking = useCallback(() => setPicking(true), []);
    const stopPicking = useCallback(() => setPicking(false), []);

    useEffect(() => {
        let cancelled = false;
        void readBytes()
            .then((next) => {
                if (cancelled) return;
                // An empty read is a failed read: a zero-length array is truthy
                // and would otherwise be handed to the column as a document.
                const ok = next !== null && next.length > 0;
                bytesRef.current = ok ? next : null;
                setBytesVersion((v) => v + 1);
                setReadFailed(!ok);
            })
            .catch((err) => {
                log.error("[PdfViewer] reading the PDF bytes failed:", err);
                if (!cancelled) {
                    bytesRef.current = null;
                    setBytesVersion((v) => v + 1);
                    setReadFailed(true);
                }
            });
        return () => {
            cancelled = true;
        };
    }, [readBytes, readKey]);

    const sendDocument = useCallback(() => {
        const onAddDocumentToChat = props.onAddDocumentToChat;
        const bytes = bytesRef.current;
        if (!onAddDocumentToChat || !bytes) return;
        // `File` copies its parts, so `bytes` stays usable afterwards — and
        // pdf.js, which *transfers* whatever it is given, only ever sees the
        // copy `pdfRasterize` takes at its own transfer point.
        onAddDocumentToChat(
            new File([bytes as Uint8Array<ArrayBuffer>], pdfAttachmentName(props.fileName), {
                type: "application/pdf",
            }),
        );
    }, [props.fileName, props.onAddDocumentToChat]);

    const headerBtn =
        "inline-flex h-6 w-6 shrink-0 items-center justify-center rounded text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text disabled:opacity-50";
    const toolBtn =
        "inline-flex h-6 shrink-0 items-center rounded border border-border-default px-2 text-11 transition-colors hover:bg-[var(--color-accent)]/10";
    const onAddRegionToChat = props.onAddRegionToChat;
    // One slot, two entries: framing needs the picker, the whole document
    // needs the bytes — neither is offered before the preview itself has
    // succeeded, and neither is offered at all without a callback to take it.
    const extraActions =
        bytesRef.current !== null && (onAddRegionToChat || props.onAddDocumentToChat) ? (
            <>
                {onAddRegionToChat && (
                    <button
                        type="button"
                        className={headerBtn}
                        onClick={() => (picking ? stopPicking() : startPicking())}
                        aria-pressed={picking}
                        data-testid="pdf-region-toggle"
                        aria-label={t("fileEditor.pdfViewer.selectRegion")}
                        title={t("fileEditor.pdfViewer.selectRegion")}
                    >
                        {picking ? <X className="h-3.5 w-3.5" /> : <Crop className="h-3.5 w-3.5" />}
                    </button>
                )}
                {props.onAddDocumentToChat && (
                    <button
                        type="button"
                        className={headerBtn}
                        onClick={sendDocument}
                        disabled={picking}
                        aria-label={t("fileEditor.pdfViewer.addDocument")}
                        title={t("fileEditor.pdfViewer.addDocument")}
                        data-testid="pdf-add-document"
                    >
                        <MessageSquarePlus className="h-3.5 w-3.5" />
                    </button>
                )}
            </>
        ) : undefined;

    return (
        <DocumentViewerFrame file={props} state={state} extraActions={extraActions}>
            {bytesRef.current ? (
                /*  One surface for both jobs: the column stays mounted, and
                 *  `framing` decides whether a pointer draws a box or pans the
                 *  document. The region callback is only ever handed to the
                 *  surface that can produce a region, and leaving framing must
                 *  not lose it — the column would remount and the user would be
                 *  back at the top of the document. */
                <PdfColumnViewer
                    key={bytesVersion}
                    bytes={bytesRef.current}
                    framing={picking}
                    onExitFraming={stopPicking}
                    {...(onAddRegionToChat ? { onAddRegionToChat } : {})}
                    fileName={pdfAttachmentName(props.fileName)}
                    addToChatDisabledTitle={props.addToChatDisabledTitle ?? null}
                />
            ) : (
                <div className="flex h-full flex-col items-center justify-center gap-2 text-xs text-text-tertiary">
                    {readFailed ? (
                        <>
                            <span>{t("fileEditor.docViewer.loadFailed")}</span>
                            <button
                                type="button"
                                className={toolBtn}
                                onClick={() => setReadKey((k) => k + 1)}
                            >
                                {t("fileEditor.docViewer.retry")}
                            </button>
                        </>
                    ) : (
                        <>
                            <Loader2 className="h-4 w-4 animate-spin" />
                            {t("fileEditor.previewLoading")}
                        </>
                    )}
                </div>
            )}
        </DocumentViewerFrame>
    );
}
