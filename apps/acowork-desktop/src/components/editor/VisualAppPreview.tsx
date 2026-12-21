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
import type { DocAppBinding } from "../../lib/docAppSave";
import { openDocSaveAs } from "../../stores/docSaveAsStore";
import { openDocInDocsView } from "../../lib/docOpen";
import { DOC_FILE_AGENT_ID } from "../../lib/doc-api";
import { primeDocFileBlobFromFileName } from "../../lib/docFileBlob";
import { useWorkspaceFileBlob } from "../../hooks/useWorkspaceFileBlob";
import { ensureAppUiReady } from "../../lib/ensureAppUi";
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
    /** null = checking / prompting; true = local ui/ ready; false = user cancelled. */
    const [uiReady, setUiReady] = useState<boolean | null>(null);
    // Bytes live in a REF, not state: React's dev performance track walks every
    // state/prop value, and a large PDF's Uint8Array would be iterated index by
    // index on every render (20s+ freeze). A version counter re-renders when
    // they arrive; the getter below hands them to AppFrame without React ever
    // seeing the array.
    const bytesRef = useRef<Uint8Array | null>(null);
    const [bytesVersion, setBytesVersion] = useState(0);
    const fileKeyForBytesRef = useRef(
        `${file.agentId}:${file.workspaceId}:${file.relPath}`,
    );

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
    /**
     * 这块面板上一次保存落成的条目。没有它，「保存」每次都会新建一个同名文件：
     * 面板的身份（`docId`）只有 doc 条目才有，而一个工作区文件第一次保存之后，
     * 它的字节已经在库里了 —— 但那件事只记在这里。
     *
     * 按文件三元组记住，而不是一个裸 docId：同一块面板会换文件（活跃 tab 变），
     * 换了文件还沿用旧条目就是写错地方。
     */
    const fileKey = `${file.agentId}:${file.workspaceId}:${file.relPath}`;
    const saveBoundRef = useRef<{ key: string; binding: DocAppBinding } | null>(null);
    const onSaveFile = useCallback(
        async ({ name, bytes, saveAs }: { name: string; bytes: Uint8Array; saveAs: boolean }) => {
            const bound =
                saveBoundRef.current?.key === fileKey ? saveBoundRef.current.binding : null;
            /**
             * 「存到哪」全在 `lib/docAppSave`：原地覆盖、第一次落 `我的文档`、
             * 新文档走 doc 目录选择器（`DocSaveAsHost` 承载）。这里只负责记住
             * 结果并 rebind —— 目标域是 doc 在线文档，不是 agent 工作区。
             *
             * 一个 doc 条目自己就是绑定的起点（面板打开的就是它），名字取自
             * 面板；工作区文件则要等第一次保存之后才有条目。
             */
            const start: DocAppBinding | null =
                bound ?? (docId ? { docId, fileName: file.fileName } : null);
            const { binding, action, docName } = await saveAppFileToDoc({
                binding: start,
                name,
                bytes,
                saveAs,
                pickDir: openDocSaveAs,
            });
            if (action === "exported") return; // 别的种类、别的条目：绑定没动
            if (action === "overwrote") {
                // 原地覆盖：doc 侧自己的缓存要跟着换，否则预览还是旧字节。
                primeDocFileBlobFromFileName(binding.docId, file.fileName, bytes);
                return { name: docName };
            }
            saveBoundRef.current = { key: fileKey, binding };
            // rebind：新建的条目成为这块面板的对象，否则用户继续编辑还在写
            // 之前那个文件——本功能的唯一硬约束。
            await openDocInDocsView(binding.docId);
            // 面板换了对象，app 的标题栏也要换成新条目的名字。
            return { name: docName };
        },
        [docId, fileKey, file.fileName],
    );

    // Re-fetch when a craft install bumps the epoch so a just-installed app
    // is picked without remounting the tab.
    const hostedAppsEpoch = useLayoutStore((s) => s.hostedAppsEpoch);
    useEffect(() => {
        let cancelled = false;
        setAppError(null);
        setUiReady(null);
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

    // ADR-127: file preview needs local ui/ — prompt install before AppFrame.
    useEffect(() => {
        if (!app) {
            setUiReady(null);
            return;
        }
        let cancelled = false;
        setUiReady(null);
        void ensureAppUiReady(app).then((ok) => {
            if (!cancelled) setUiReady(ok);
        });
        return () => {
            cancelled = true;
        };
        // app object identity churns on listApps; gate on id + epoch only.
    // eslint-disable-next-line react-hooks/exhaustive-deps -- intentional
    }, [app?.id, hostedAppsEpoch]);

    useEffect(() => {
        const key = `${file.agentId}:${file.workspaceId}:${file.relPath}`;
        if (fileKeyForBytesRef.current !== key) {
            fileKeyForBytesRef.current = key;
            bytesRef.current = null;
            setBytesVersion((v) => v + 1);
        }
    }, [file.agentId, file.workspaceId, file.relPath]);

    useEffect(() => {
        if (!blobState.blob) {
            // fs-watch invalidation clears the LRU before the refetch lands.
            // Keep the last hand-off so AppFrame stays mounted (persist is fine;
            // tearing down the iframe is not).
            if (blobState.loading || bytesRef.current) {
                return;
            }
            bytesRef.current = null;
            setBytesVersion((v) => v + 1);
            return;
        }
        let cancelled = false;
        void blobState.blob.arrayBuffer().then((buf) => {
            if (cancelled) return;
            const next = new Uint8Array(buf);
            // New disk bytes → AppFrame re-opens the document inside the same
            // iframe (canvas refresh). Do not unmount AppFrame for this.
            // AppFrame's sameBytes guard skips a no-op reopen when content matches.
            bytesRef.current = next;
            setBytesVersion((v) => v + 1);
        });
        return () => {
            cancelled = true;
        };
    }, [blobState.blob, blobState.loading]);

    /**
     * Stable identity: `AppFrame` re-sends the document whenever this prop
     * changes, and the app treats a re-sent document as a fresh open (it
     * reloads, dropping cursor and undo). A bare object literal made every
     * re-render of this pane — a file-tree refresh, a status tick — look like
     * an edit from outside.
     */
    const openFile = useMemo(() => {
        const bytes = bytesRef.current;
        return bytes
            ? {
                  name: file.fileName,
                  // Design doc 39: bridge subscribes to live with the workspace
                  // rel path (not just the basename).
                  path: file.relPath.replace(/\\/g, "/"),
                  getBytes: () => bytes,
              }
            : null;
    }, [file.fileName, file.relPath, bytesVersion]);

    if (appError) {
        return (
            <div className="flex h-full flex-col items-center justify-center gap-2 p-6 text-xs text-text-tertiary">
                <AlertCircle className="h-4 w-4" />
                <span>{appError}</span>
            </div>
        );
    }
    if (blobState.error && !bytesRef.current) {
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
    // First open only: once bytes are in hand, keep AppFrame mounted across
    // fs-watch blob reloads (design doc 39 live path).
    if (!app || uiReady === null || (!bytesRef.current && (blobState.loading || !blobState.blob))) {
        return (
            <div className="flex h-full items-center justify-center gap-2 text-xs text-text-tertiary">
                <Loader2 className="h-4 w-4 animate-spin" />
                {t("fileEditor.previewLoading")}
            </div>
        );
    }

    if (!uiReady) {
        const name = app.nav_label || app.name || app.id;
        return (
            <div className="flex h-full flex-col items-center justify-center gap-3 p-6 text-xs text-text-tertiary">
                <AlertCircle className="h-4 w-4" />
                <span className="max-w-sm text-center">
                    {t("extensions.uiInstallNeededMessage", { app: name })}
                </span>
                <button
                    type="button"
                    className="rounded-md btn-accent px-3 py-1.5 text-xs text-white"
                    onClick={() => {
                        setUiReady(null);
                        void ensureAppUiReady(app).then(setUiReady);
                    }}
                >
                    {t("extensions.installUi")}
                </button>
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
