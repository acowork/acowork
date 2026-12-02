/**
 * Editor-pane preview of a visual hosted-app workspace file (ADR-121).
 *
 * Lives next to ImageViewer / PDF viewers — never inside VirtualRowList.
 * Bytes come from the workspace file API; the iframe is a viewer, not the
 * MCP backend.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Loader2, AlertCircle } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { listApps, type AppDto } from "../../lib/apps-api";
import { saveAppFileToDoc } from "../../lib/docAppSave";
import { openDocSaveAs } from "../../stores/docSaveAsStore";
import { useDocEditorStore } from "../../stores/doc/editorStore";
import { DOC_FILE_AGENT_ID } from "../../lib/doc-api";
import { primeDocFileBlobFromFileName } from "../../lib/docFileBlob";
import { saveDocFile } from "../../lib/doc-api";
import { useWorkspaceFileBlob } from "../../hooks/useWorkspaceFileBlob";
import { useLayoutStore } from "../../stores/layoutStore";
import { AppFrame } from "../apps/AppFrame";
import { pickVisualApp, visualPreviewSearch } from "./visualCanvas";

/**
 * Everything this pane needs from the file it previews — the same triple the
 * byte source and the app's `openFile` channel use. Deliberately not `OpenFile`:
 * the doc library previews its imported files through the same component, and a
 * document entry has no editor tab behind it.
 */
export interface VisualPreviewFile {
    /** Editor tab id — only the save-bounce stamp needs it. Absent outside the
     *  editor (doc library), where a write-back has nowhere to land anyway: an
     *  imported file entry is read-only by design. */
    id?: string;
    agentId: string;
    workspaceId: string;
    relPath: string;
    fileName: string;
    previewSeq?: number;
}

export function VisualAppPreview({ file }: { file: VisualPreviewFile }) {
    const { t } = useTranslation();
    const [app, setApp] = useState<AppDto | null>(null);
    const [appError, setAppError] = useState<string | null>(null);
    // Bytes live in a REF, not state: React's dev performance track walks every
    // state/prop value, and a large PDF's Uint8Array would be iterated index by
    // index on every render (20s+ freeze). A version counter re-renders when
    // they arrive; the getter below hands them to AppFrame without React ever
    // seeing the array.
    const bytesRef = useRef<Uint8Array | null>(null);
    const [bytesVersion, setBytesVersion] = useState(0);

    const blobState = useWorkspaceFileBlob(
        {
            agentId: file.agentId,
            workspaceId: file.workspaceId,
            relPath: file.relPath,
        },
        { mode: "blob", reloadSeq: file.previewSeq },
    );

    /**
     * Write-back (ADR-121): the app's Save lands on whatever the surface
     * opened — a workspace file in the editor tab, a library entry in the doc
     * pane. New file / Save As always go to the document library (default
     * 我的文档), never back into the agent workspace.
     */
    const docId = file.agentId === DOC_FILE_AGENT_ID ? file.workspaceId : null;
    const onSaveFile = useCallback(
        async ({ name, bytes, saveAs }: { name: string; bytes: Uint8Array; saveAs: boolean }) => {
            if (docId && !saveAs) {
                // The document library owns these bytes: save back onto the
                // entry, not into a workspace the entry does not live in.
                await saveDocFile(docId, bytes);
                // 缓存刷新由 doc 侧代劳：三元组怎么拼、key 怎么算，是它的契约。
                primeDocFileBlobFromFileName(docId, file.fileName, bytes);
                return;
            }
            /**
             * 新文件 / 另存为：目标域是 doc 在线文档，**不是** agent 工作区。
             * 默认落 `我的文档`；另存为弹 doc 目录选择器（默认项仍是它）。
             * 落点与去重由 `lib/docAppSave` 决定，选择器由 AppLayout 的
             * `DocSaveAsHost` 承载 —— 这里只做「问目录 + rebind」。
             */
            const { doc } = await saveAppFileToDoc({
                name,
                bytes,
                saveAs,
                pickDir: openDocSaveAs,
            });
            // rebind：新建的条目成为这块面板的对象，否则用户继续编辑还在写
            // 旧文件——本功能的唯一硬约束。
            await useDocEditorStore.getState().openDoc(doc.doc_id);
        },
        [docId],
    );

    // Re-fetch when a craft install bumps the epoch so a just-installed app
    // is picked without remounting the tab.
    const hostedAppsEpoch = useLayoutStore((s) => s.hostedAppsEpoch);
    useEffect(() => {
        let cancelled = false;
        setAppError(null);
        void listApps()
            .then((apps) => {
                if (cancelled) return;
                setAppError(null);
                setApp(pickVisualApp(apps, file.fileName));
            })
            .catch((e) => {
                if (!cancelled) setAppError(e instanceof Error ? e.message : String(e));
            });
        return () => {
            cancelled = true;
        };
    }, [file.fileName, hostedAppsEpoch]);

    useEffect(() => {
        if (!blobState.blob) {
            bytesRef.current = null;
            setBytesVersion((v) => v + 1);
            return;
        }
        let cancelled = false;
        void blobState.blob.arrayBuffer().then((buf) => {
            if (cancelled) return;
            bytesRef.current = new Uint8Array(buf);
            setBytesVersion((v) => v + 1);
        });
        return () => {
            cancelled = true;
        };
    }, [blobState.blob]);

    /**
     * Stable identity: `AppFrame` re-sends the document whenever this prop
     * changes, and the app treats a re-sent document as a fresh open (it
     * reloads, dropping cursor and undo). A bare object literal made every
     * re-render of this pane — a file-tree refresh, a status tick — look like
     * an edit from outside.
     */
    const openFile = useMemo(() => {
        const bytes = bytesRef.current;
        return bytes ? { name: file.fileName, getBytes: () => bytes } : null;
    }, [file.fileName, bytesVersion]);

    if (appError) {
        return (
            <div className="flex h-full flex-col items-center justify-center gap-2 p-6 text-xs text-text-tertiary">
                <AlertCircle className="h-4 w-4" />
                <span>{appError}</span>
            </div>
        );
    }
    if (blobState.error) {
        return (
            <div className="flex h-full flex-col items-center justify-center gap-2 p-6 text-xs text-text-tertiary">
                <AlertCircle className="h-4 w-4" />
                <span>{t("fileEditor.previewLoadFailed")}</span>
                <button
                    type="button"
                    className="rounded border border-border-default px-2 py-1 hover:bg-[var(--color-accent)]/10"
                    onClick={blobState.retry}
                >
                    {t("fileEditor.previewRetry")}
                </button>
            </div>
        );
    }
    if (!app || blobState.loading) {
        return (
            <div className="flex h-full items-center justify-center gap-2 text-xs text-text-tertiary">
                <Loader2 className="h-4 w-4 animate-spin" />
                {t("fileEditor.previewLoading")}
            </div>
        );
    }

    return (
        <>
            <AppFrame
                app={app}
                search={visualPreviewSearch(app, file.relPath)}
                openFile={openFile}
                onSaveFile={onSaveFile}
            />
        </>
    );
}
