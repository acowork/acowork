import { useState, useRef, useEffect, useCallback, useMemo, Suspense } from "react";
import { useTranslation } from "../../i18n/useTranslation";
import { useFileEditorStore, registerFileDisposer, sourceRelPath, type OpenFile } from "../../stores/fileEditorStore";
import { useGitStore } from "../../stores/gitStore";
import { useSettingsStore } from "../../stores/settingsStore";
import { useWorkspaceStore } from "../../stores/workspaceStore";
import { useFileTreeStore, getCachedWorkspaceRoot, treeKey, isReadyNode } from "../../stores/fileTree";
import { useChatStore } from "../../stores/chatStore";
import { useAgentStore } from "../../stores/agentStore";
import { useEditorStatusStore } from "../../stores/editorStatusStore";
import { FileStatusFooter, type FileStatusClusterActiveFile } from "./FileStatusCluster";
import { useLspClientPool } from "../../hooks/useLspClientPool";
import { useWorkspaceFileBlob } from "../../hooks/useWorkspaceFileBlob";
import { cn } from "../../lib/utils";
import { DIALOG_FRAME_CLASS } from "../../lib/dialogChrome";
import { CAPSULE_PANE_CN } from "../common/capsule";
import { X, Save, Loader2, FileText, MessageSquarePlus, Eye, Code2, Locate, RefreshCw, XSquare, Files, AlertCircle, SquareTerminal } from "lucide-react";
import Editor, { DiffEditor, type OnMount } from "@monaco-editor/react";
import { initMonaco } from "../../lib/monacoBootstrap";
import { getActiveThemePack, subscribeThemePacks } from "../../styles/themePacks";
import { ensureSurfaceTheme, lastSurfaceThemeName } from "./monacoSurfaceTheme";
import { ScrollableTabBar } from "../common/ScrollableTabBar";
import { TabItem } from "../common/tab";
import { SetiIcon } from "../common/SetiIcon";
import { getFileIcon } from "../workspace/FileTree/fileIcons";
import { registerLspProviders, disposeModelForFile, unpinPreviewModel } from "./lspProviders";
import { LspDocumentTracker } from "./LspDocumentTracker";
import { HOSTED_PREVIEW_EXT_RE, WORKSPACE_PREVIEW_EXT_RE } from "./filePreview";
import {
  ContextMenu,
  useContextMenu,
  type ContextMenuItem,
} from "../common/ContextMenu";
import { MarkdownPreviewView } from "./MarkdownPreviewView";
import { flashSearchHitLine } from "./searchHitFlash";
import { DocMarkdownView } from "../../views/doc/DocMarkdownView";
import { docEntryExt, isImportedEntry, type DocEntryRef } from "../../lib/docEntry";
import { docFileRef } from "../../lib/docFileBlob";
import type { DocRichEditor } from "../doc/editor/DocRichEditor";
import { useDocHealthStore } from "../../stores/doc/healthStore";
import type { AppDto } from "../../lib/apps-api";

/** Raster / SVG extensions that use ImageViewer (same set as DocFilePreview). */
const DOC_IMAGE_EXT_RE = /^(?:png|jpe?g|gif|webp|bmp|svg)$/;
import { UrlPreviewView } from "./UrlPreviewView";
import { usePreviewBridge } from "../../hooks/usePreviewBridge";
import { closeAllPreviews, closePreview } from "../../lib/previewHost";
import { usePreviewSessionStore } from "../../stores/previewSessionStore";
import { WorkspaceHtmlPreview } from "./WorkspaceHtmlPreview";
import { ImageViewer } from "./ImageViewer";
import { VisualAppPreview } from "./VisualAppPreview";
import { isHostedPreviewCandidate, pickVisualApp, useHostedApps } from "./visualCanvas";
import type { ImagePoint, ImageRect } from "./imageViewerGeometry";
import { ShellTabPane } from "../shell/ShellTabPane";
import { GitVirtualNav } from "./GitVirtualNav";
import { CommitPicker } from "./CommitPicker";
import { MarkdownToolbar } from "../markdown/MarkdownToolbar";
import { registerMarkdownTableNavigation } from "../markdown/editorAid";
import type { IDisposable } from "monaco-editor";
import { GoToFilePalette } from "./GoToFilePalette";
import { SymbolSearchPanel } from "./SymbolSearchPanel";
import { useSearchStore } from "../../stores/searchStore";
import { Tooltip } from "../common/Tooltip";
import { log } from "../../lib/logger";
import { useActiveSessionReadOnly } from "../../lib/session-write-access";
import { useAddToChatTarget, attachWorkspaceRef } from "../../lib/addToChat";
import {
    attachFileToChatComposer,
    attachImageToChatComposer,
    insertIntoChatComposer,
} from "../../lib/chatComposerBridge";
// Type-only: the viewer component itself stays lazy-loaded (its payload is a
// PDF engine), but the shape of the hand-off the panel builds is shared.
import type { PdfChatProps } from "./PdfViewer";
import { renderDocumentViewer } from "./documentViewer";
import { FavoriteButton } from "../doc/FavoriteButton";

/**
 * Encode a UTF-8 text string to base64 in a way that survives non-ASCII
 * characters (the standard `btoa` only accepts code points 0–255).
 *
 * Used by the SVG preview branch to wrap raw XML markup (delivered by the
 * gateway as plain text — SVG is no longer in BINARY_EXTENSIONS) into a
 * base64 data URI. Encoding to base64 avoids the fragility of percent-
 * encoding `#`, `<`, `>` and other SVG/XML-meaningful characters in a
 * `data:image/svg+xml;utf8,...` URI.
 *
 * Uses an explicit loop instead of `String.fromCharCode(...bytes)` because
 * spread blows the call stack for inputs above ~120 KB (V8 limit ~65 535
 * args). A plain `for` loop handles arbitrarily large SVGs.
 */
function encodeTextToBase64(text: string): string {
    const bytes = new TextEncoder().encode(text);
    let binary = "";
    for (let i = 0; i < bytes.length; i++) {
        binary += String.fromCharCode(bytes[i]);
    }
    return btoa(binary);
}

/**
 * Files that support BOTH source editing and rendered preview.
 * Keep in sync with the workspace-panel entry points (file-tree
 * double-click, search select, right-click "Preview" item) — they share
 * the same regex via `./filePreview.WORKSPACE_PREVIEW_EXT_RE` so this
 * rule can't drift out of sync. Raster images (png/jpg/gif/webp) are
 * intentionally excluded — their "source" is just a base64 blob, so
 * toggling to a source pane adds no value. Document-preview files are
 * excluded for the same reason with the extra bite that their tab holds
 * NO content at all (bytes go to the viewer, see DOC_SOURCE_HIDDEN_RE).
 */
function supportsPreviewToggle(file: OpenFile): boolean {
    return (
        file.kind === "file" &&
        !DOC_SOURCE_HIDDEN_RE.test(file.fileName) &&
        WORKSPACE_PREVIEW_EXT_RE.test(file.fileName)
    );
}

/** Markdown doc-service tabs: edit (Tiptap) ↔ preview, same chrome as workspace. */
function isEditableDocTab(file: OpenFile): boolean {
    return file.kind === "doc" && !(file.docEntry && isImportedEntry(file.docEntry));
}

// ── Document viewers (remote file preview plan) ─────────────────────
// Lazy: the parser payloads (SheetJS / JSZip) only load when a document
// tab actually mounts, never in the main bundle. Office formats without
// a craft app render CraftInstallPanel (no local convert path).

/**
 * Document extensions with NO Monaco path at all — the tab's `content`
 * is empty by design (fileEditorStore skips the base64 JSON read for
 * them), so falling through to the editor would show a blank page.
 * This is the same table the store reads: `HOSTED_PREVIEW_EXT_RE` in
 * `./filePreview`. CSV and the image formats with a built-in viewer are
 * deliberately absent: their content loads as text / bytes, so edit mode
 * (and the source toggle) still work; only their PREVIEW goes to the
 * sheet / image renderer.
 */
const DOC_SOURCE_HIDDEN_RE = HOSTED_PREVIEW_EXT_RE;
/** Extensions rendered by the sheet viewer in preview mode (CSV only now;
 *  xlsx/xls need GridCraft). */
const SHEET_EXT_RE = /\.csv$/i;

/** Whether this tab is (or previews as) a document viewer file. */
function isDocumentViewerFile(file: OpenFile): boolean {
    if (file.kind !== "file") return false;
    return (
        DOC_SOURCE_HIDDEN_RE.test(file.fileName) ||
        (file.mode === "preview" && SHEET_EXT_RE.test(file.fileName))
    );
}

/**
 * The "send this document to the agent" hand-off, assembled by the panel and
 * handed to whichever document viewer is mounted.
 *
 * Split this way for the same reason the image viewer's is: the viewer knows
 * how to produce bytes (crop a page region, read the PDF it is previewing),
 * and ONLY the panel knows the workspace-relative path the agent's own tools
 * resolve and whether the live composer can take anything at all. A viewer
 * that built its own prompt would have to be told the path anyway.
 *
 * `Required`: the panel always wires up all three. The viewer declares them
 * optional, so a surface without a composer to feed (a test, a future
 * read-only pane) can mount it without pretending to offer a hand-off.
 */
type DocChatHandoff = Required<PdfChatProps>;

/** Pick the viewer component for a document tab by extension. */
function renderDocViewer(file: OpenFile, docChat: DocChatHandoff) {
    return renderDocumentViewer(file, docChat);
}

/**
 * Imported doc-library entry opened in the chat FileEditorPanel tab strip.
 * Mirrors the workspace craft / image / documentViewer chain so pptx/docx/…
 * stay in the middle column — never DocOpenInHostedApp (that leaves Chat).
 */
function ImportedDocTabPreview({
    entry,
    tabId,
    previewSeq,
    waitForVisualApp,
    visualApp,
    loadingLabel,
    addToChatUnavailable,
}: {
    entry: DocEntryRef;
    tabId: string;
    previewSeq?: number;
    waitForVisualApp: boolean;
    visualApp: AppDto | null;
    loadingLabel: string;
    addToChatUnavailable: string;
}) {
    const ref = docFileRef(entry);
    const previewFile = {
        id: tabId,
        agentId: ref.agentId,
        workspaceId: ref.workspaceId,
        relPath: ref.relPath,
        fileName: ref.fileName,
        previewSeq,
    };
    const ext = (docEntryExt(entry) ?? "").toLowerCase();
    const isImage = DOC_IMAGE_EXT_RE.test(ext);
    const imageBlob = useWorkspaceFileBlob(isImage ? ref : null, {
        mode: "url",
        reloadSeq: previewSeq,
    });

    if (waitForVisualApp) {
        return (
            <div className="flex h-full items-center justify-center gap-2 text-xs text-text-tertiary">
                <Loader2 className="h-4 w-4 animate-spin" />
                {loadingLabel}
            </div>
        );
    }
    if (visualApp) {
        return (
            <div className="h-full min-h-0">
                <VisualAppPreview file={previewFile} />
            </div>
        );
    }
    if (isImage) {
        if (imageBlob.error) {
            return (
                <div className="flex h-full flex-col items-center justify-center gap-2 text-xs text-text-tertiary">
                    <AlertCircle className="h-4 w-4" />
                    <span className="break-all">{imageBlob.error}</span>
                </div>
            );
        }
        if (!imageBlob.blobUrl) {
            return (
                <div className="flex h-full items-center justify-center gap-2 text-xs text-text-tertiary">
                    <Loader2 className="h-4 w-4 animate-spin" />
                    {loadingLabel}
                </div>
            );
        }
        return (
            <ImageViewer
                src={imageBlob.blobUrl}
                fileName={ref.fileName}
                addToChatDisabledTitle={addToChatUnavailable}
                onAddPointToChat={() => {}}
                onAddRegionToChat={() => {}}
            />
        );
    }
    return (
        <Suspense
            fallback={
                <div className="flex h-full items-center justify-center gap-2 text-xs text-text-tertiary">
                    <Loader2 className="h-4 w-4 animate-spin" />
                    {loadingLabel}
                </div>
            }
        >
            {renderDocumentViewer(previewFile, {})}
        </Suspense>
    );
}

/**
 * The file pane.
 *
 * `rightGutter` is the strip the pane keeps between its content and the
 * window's right edge. The window's edge is the trigger that slides the
 * workspace panel out, and the pane's scrollbar lives right there — so the
 * gutter is what keeps a scrollbar click from becoming a peek. It is
 * padding on the pane, not a sibling spacer: the pane's own width (and
 * every width calculation that goes with it) stays exactly as it was.
 */
export function FileEditorPanel({ width, rightGutter = 0 }: { width: number; rightGutter?: number }) {
    const { t } = useTranslation();

    const openFiles = useFileEditorStore((s) => s.openFiles);
    const activeFileId = useFileEditorStore((s) => s.activeFileId);
    const setActiveFile = useFileEditorStore((s) => s.setActiveFile);
    const updateContent = useFileEditorStore((s) => s.updateContent);
    const saveFile = useFileEditorStore((s) => s.saveFile);
    const closeFile = useFileEditorStore((s) => s.closeFile);
    const closeOthers = useFileEditorStore((s) => s.closeOthers);
    const closeAllFiles = useFileEditorStore((s) => s.closeAllFiles);
    const refreshFile = useFileEditorStore((s) => s.refreshFile);
    const refreshDoc = useFileEditorStore((s) => s.refreshDoc);
    const openFile = useFileEditorStore((s) => s.openFile);
    const openPreview = useFileEditorStore((s) => s.openPreview);
    const setOpenFileMode = useFileEditorStore((s) => s.setOpenFileMode);
    const getActiveSessionId = useChatStore((s) => s.getActiveSessionId);
    const selectedAgentId = useAgentStore((s) => s.selectedAgentId);
    const docHealthy = useDocHealthStore((s) => s.healthy);

    // Lazy-load Tiptap the same way DocsView does — keep micromark/Tiptap
    // out of the chat-first chunk.
    const [RichEditorComp, setRichEditorComp] = useState<typeof DocRichEditor | null>(null);
    const [richFailed, setRichFailed] = useState(false);
    useEffect(() => {
        let cancelled = false;
        import("../doc/editor/DocRichEditor").then(
            (mod) => {
                if (!cancelled) setRichEditorComp(() => mod.DocRichEditor);
            },
            () => {
                if (!cancelled) setRichFailed(true);
            },
        );
        return () => {
            cancelled = true;
        };
    }, []);
    // The composer "Add to Chat" writes to: the Chat session on the Chat
    // surface, the execution session on the exec surface.
    const addToChatTarget = useAddToChatTarget(selectedAgentId);
    const sessionWorkspaceMap = useWorkspaceStore((s) => s.sessionWorkspaceMap);
    const requestLocate = useWorkspaceStore((s) => s.requestLocate);

    const theme = useSettingsStore((s) => s.theme);
    const fontSize = useSettingsStore((s) => s.fontSize);
    const [closingFileId, setClosingFileId] = useState<string | null>(null);
    const [diffEditor, setDiffEditor] = useState<
        import("monaco-editor").editor.IStandaloneDiffEditor | null
    >(null);
    // Reset the DiffEditor state when the active tab changes — Monaco's
    // onMount will repopulate it on the next render once the new
    // DiffEditor mounts. Without this, GitVirtualNav briefly holds a
    // dead IStandaloneDiffEditor reference for one render cycle when
    // switching between two diff tabs, and a click in that window
    // would call goToDiff() on a disposed instance.
    useEffect(() => {
        setDiffEditor(null);
    }, [activeFileId]);
    // Shared with the doc-library preview — one loader, one answer to
    // "which app claims this extension".
    const hostedApps = useHostedApps();
    // Monaco is loaded in the background (lib/monacoBootstrap.ts) so first
    // paint does not wait for it; gate <Editor> on it being ready. A failed
    // load must not leave an eternal spinner with no trace — monacoBootstrap
    // logs the error and drops its cached rejection, so remounting this panel
    // (close the last tab, reopen a file) performs the retry.
    const [monacoReady, setMonacoReady] = useState(false);
    const [monacoFailed, setMonacoFailed] = useState(false);
    useEffect(() => {
        let cancelled = false;
        initMonaco().then(
            () => {
                if (!cancelled) setMonacoReady(true);
            },
            () => {
                if (!cancelled) setMonacoFailed(true);
            },
        );
        return () => {
            cancelled = true;
        };
    }, []);
    // Tab right-click context menu. Payload is the fileId of the tab that
    // was right-clicked — items read it from `useContextMenu().payload` to
    // decide which file to act on.
    const tabMenu = useContextMenu<{ fileId: string }>();
    // Batch close confirmation (Close Others / Close All with dirty files)
    const [batchCloseRequest, setBatchCloseRequest] = useState<
        { kind: "others" | "all"; fileIds: string[]; dirtyCount: number; keepFileId?: string } | null
    >(null);
    const [showGoToFile, setShowGoToFile] = useState(false);
    const [showSymbolSearch, setShowSymbolSearch] = useState(false);
    const editorRef = useRef<Parameters<OnMount>[0] | null>(null);
    const monacoRef = useRef<typeof import("monaco-editor") | null>(null);
    // DiffEditor instance — state (not just a ref) so GitVirtualNav
    // re-renders when Monaco finishes mounting and we can show the
    // up / down hunk-jump buttons. DiffEditor remounts when the user
    // switches diff tabs (the `original` / `modified` props change),
    // so we clear it to null on unmount via the onMount teardown.
    // (cursor / selectedCount moved to useEditorStatusStore — see Monaco
    //  selection handler below. The local useState was only used by the
    //  per-file status bar that PR-3 removed.)
    // Selection range for "Add to Chat" floating button
    const [selectionRange, setSelectionRange] = useState<{ startLine: number; endLine: number } | null>(null);
    const [addToChatPos, setAddToChatPos] = useState<{ top: number; left: number } | null>(null);
    const lspProvidersRef = useRef<IDisposable | null>(null);
    const documentTrackerRef = useRef<LspDocumentTracker | null>(null);
    // Track the previous lspClient to detect reconnections
    const prevLspClientRef = useRef<typeof lspClient>(null);
    // When Monaco's peek widget navigates to a different file, we store the
    // target position here and apply it inside onDidChangeModel — the single
    // authoritative entry point for cross-file navigation. The Editor is no
    // longer keyed on activeFile.id, so model switching is synchronous and
    // we no longer need a separate useEffect-based fallback.
    const pendingNavigationRef = useRef<{ line: number; column: number; endLineNumber?: number; endColumn?: number } | null>(null);
    // Per-model view state cache (cursor / scroll / selection / folding).
    // Without per-file Editor remounts, undo history and scroll position would
    // bleed across files; we save/restore view state on model boundaries.
    const viewStatesRef = useRef<Map<string, unknown>>(new Map());
    // Guard to prevent overriding ICodeEditorService.openCodeEditor more than once
    // (it's a shared singleton service, not per-editor).
    const codeEditorOverriddenRef = useRef(false);

    const activeFile = openFiles.find((f) => f.id === activeFileId) ?? null;
    // The status footer needs only a structural subset of the active file —
    // trim it here so the footer stays a pure renderer.
    const clusterActiveFile: FileStatusClusterActiveFile | null = activeFile
        ? {
              fileName: activeFile.fileName,
              language: activeFile.language,
              mimeType: activeFile.mimeType,
              mode: activeFile.mode,
              kind: activeFile.kind,
              url: activeFile.url,
              relPath: activeFile.relPath,
              loading: activeFile.loading,
              agentId: activeFile.agentId,
          }
        : null;
    const visualApp =
        activeFile && hostedApps ? pickVisualApp(hostedApps, activeFile.fileName) : null;
    const waitForVisualApp =
        !!activeFile && hostedApps === null && isHostedPreviewCandidate(activeFile.fileName);


    // Diff banner commit pickers. The two banners ("HEAD" / "Working
    // Tree") on a diff tab are buttons - clicking opens this picker
    // anchored under the button. Only one side is open at a time.
    const [pickerSide, setPickerSide] = useState<"base" | "head" | null>(null);
    const [baseAnchor, setBaseAnchor] = useState<HTMLElement | null>(null);
    const [headAnchor, setHeadAnchor] = useState<HTMLElement | null>(null);

    const fetchDiff = useGitStore((s) => s.fetchDiff);
    const updateDiffRefs = useFileEditorStore((s) => s.updateDiffRefs);

    /** Apply a new base/head ref pair: re-fetch and replace the diff
     *  tab content in place (no remount, no flicker). The base/head
     *  refs on the OpenFile are updated so the banner labels render
     *  the new selection immediately. */
    const applyDiffRefs = useCallback(
        async (baseRef: string, headRef: string) => {
            if (!activeFile) return;
            try {
                const diff = await fetchDiff(
                    activeFile.agentId,
                    activeFile.workspaceId,
                    sourceRelPath(activeFile),
                    baseRef,
                    headRef,
                );
                updateDiffRefs(activeFile.id, baseRef, headRef);
                useFileEditorStore.getState().setVirtualFileContent(
                    activeFile.id,
                    diff.modified,
                );
                useFileEditorStore.setState((s) => ({
                    openFiles: s.openFiles.map((f) =>
                        f.id === activeFile.id
                            ? {
                                  ...f,
                                  originalContent: diff.original,
                                  // Re-render the placeholder when the new
                                  // pair degrades (binary) or has no
                                  // changes at all — the kind belongs to
                                  // this ref pair, not to the tab.
                                  gitDiffKind: diff.kind,
                              }
                            : f,
                    ),
                }));
            } catch (e) {
                console.error("[FileEditorPanel] applyDiffRefs failed:", e);
            }
        },
        [activeFile, fetchDiff, updateDiffRefs],
    );

    // ── Locate-in-tree eligibility ──────────────────────────────────
    // The button is only enabled when the active file lives in the currently
    // selected agent AND the currently active session's workspace. Otherwise
    // the workspace tree wouldn't actually contain this file (or it'd be the
    // wrong file), and revealing it would be misleading.
    const activeSessionId = selectedAgentId ? getActiveSessionId(selectedAgentId) : null;
    // ADR-076: gates the "Add to Chat" entry points (see the
    // `addToChatDisabledReason` reasons below).
    const readOnlySession = useActiveSessionReadOnly();
    const currentWorkspaceId = activeSessionId
        ? (sessionWorkspaceMap[activeSessionId] ?? "__agent_home__")
        : null;

    type LocateDisabledReason = "no-file" | "loading" | "url-preview" | "wrong-agent" | "wrong-workspace" | null;
    const locateDisabledReason: LocateDisabledReason = (() => {
        if (!activeFile) return "no-file";
        if (activeFile.loading) return "loading";
        if (activeFile.kind === "url") return "url-preview";
        if (activeFile.agentId !== selectedAgentId) return "wrong-agent";
        if (currentWorkspaceId !== null && activeFile.workspaceId !== currentWorkspaceId) return "wrong-workspace";
        return null;
    })();
    const locateDisabled = locateDisabledReason !== null;

    // ── "Add to Chat" disabled reason ─────────────────────────────────
    // Mirrors locateDisabledReason so the UX hint is identical. A file
    // that belongs to a different agent or workspace must NOT be
    // attached to the current session's chat context — that would smuggle
    // cross-agent paths into another agent's prompt AND would 401/403 at
    // the gateway when the LLM tries to read it (workspace-scoped auth).
    //
    // Note: "loading" is intentionally NOT a reason here. A user can still
    // attach a file mid-load; the attached-context payload only needs the
    // relPath/absPath, not the loaded content.
    type AddToChatDisabledReason = "no-file" | "url-preview" | "wrong-agent" | "wrong-workspace" | "read-only-session" | "no-session" | null;
    const addToChatDisabledReason: AddToChatDisabledReason = (() => {
        if (!activeFile) return "no-file";
        if (activeFile.kind === "url") return "url-preview";
        if (activeFile.agentId !== selectedAgentId) return "wrong-agent";
        // `__agent_home__` is this agent's own root, readable from EVERY
        // session of it (the workspace file route drops `workspace_id` for
        // it), so it is never the cross-workspace case this guard exists for.
        // Without the exemption every `artifacts/…` image a turn produces —
        // i.e. every image thumbnail in the deliverables row, which the
        // runtime writes to the agent home — greyed out the chat hand-off on
        // a session whose workspace is a project.
        if (
            currentWorkspaceId !== null &&
            activeFile.workspaceId !== currentWorkspaceId &&
            activeFile.workspaceId !== "__agent_home__"
        ) return "wrong-workspace";
        // ADR-076 + design 27 Wave 5: a reference has to land in a composer
        // that can actually send it. A read-only execution session cannot, but
        // the Chat surface beside one still can — so the target resolver
        // decides and `readOnlySession` only picks which tooltip to show.
        if (addToChatTarget === null) return readOnlySession ? "read-only-session" : "no-session";
        return null;
    })();

    /** Same reason, phrased for the image viewer's context menu. `null` =
     *  the gesture is live; a string = the item is disabled with this tooltip,
     *  so the viewer never has to know WHY a composer is unreachable. */
    const addToChatDisabledTitle = useMemo<string | null>(() => {
        switch (addToChatDisabledReason) {
            case null:
                return null;
            case "read-only-session":
                return t("chatPanel.readOnlySession");
            case "no-session":
                return t("workspace.search.addToChatDisabled.no-session");
            default:
                // wrong-agent / wrong-workspace / no-file / url-preview: the
                // tab is not addressable from the current session, which for
                // an image preview is one condition worth one sentence.
                return t("fileEditor.imageViewer.unavailable");
        }
    }, [addToChatDisabledReason, t]);

    /**
     * Image src for the preview branch, or `null` while the bytes are
     * still in flight (an empty `content` would otherwise render as a
     * broken image first and load on the next tick).
     *
     * Raster images come from the blob path (`workspaceFileBlob` via the
     * Gateway raw-file route) — a `blob:` URL is same-origin for the
     * viewer's canvas just like the `data:` URL it replaced, and it skips
     * the base64 round-trip through the JSON content endpoint.
     *
     * SVG keeps the text route: it arrives as raw XML (`workspace_query_impl::
     * BINARY_EXTENSIONS` excludes it), the preview must reflect the EDIT
     * buffer rather than disk (the source toggle edits it), and base64 is
     * robust against the `#`, `<`, `>` characters a utf8 data URI would
     * have to percent-encode.
     */
    const isRasterImagePreview =
        !!activeFile &&
        activeFile.kind === "file" &&
        !activeFile.loading &&
        (activeFile.mimeType?.startsWith("image/") ?? false) &&
        activeFile.mimeType !== "image/svg+xml";
    const rasterImageBlob = useWorkspaceFileBlob(
        isRasterImagePreview && activeFile
            ? {
                agentId: activeFile.agentId,
                workspaceId: activeFile.workspaceId,
                relPath: activeFile.relPath,
            }
            : null,
        { mode: "url", reloadSeq: activeFile?.previewSeq },
    );
    const activeImageSrc = useMemo<string | null>(() => {
        if (!activeFile || activeFile.kind !== "file") return null;
        if (activeFile.loading || !activeFile.mimeType?.startsWith("image/")) return null;
        return activeFile.mimeType === "image/svg+xml"
            ? `data:${activeFile.mimeType};base64,${encodeTextToBase64(activeFile.content)}`
            : rasterImageBlob.blobUrl;
    }, [activeFile, rasterImageBlob.blobUrl]);

    const handleLocateInTree = useCallback(() => {
        if (!activeFile || locateDisabled || !selectedAgentId || !activeSessionId) return;
        // The locate request itself is what brings the tree into view:
        // AppLayout turns it into the floating peek when the panel is
        // folded away, and the tree consumes the same request to reveal
        // the file.
        requestLocate({
            agentId: activeFile.agentId,
            workspaceId: activeFile.workspaceId,
            sessionId: activeSessionId,
            // Virtual tabs (diff/log) prefix relPath for monaco URI
            // disambiguation — FileTree locate must use the real path.
            relPath: sourceRelPath(activeFile),
        });
    }, [activeFile, locateDisabled, selectedAgentId, activeSessionId, requestLocate]);

    // Resolve workspace root for LSP URI mapping.
    // Monaco's Uri.parse() cannot handle Windows file URIs (file:///C:/...),
    // so we use relPath as the model path (producing file:///core/... which
    // Monaco accepts). The LSP layer then maps relative URIs to absolute ones
    // using the workspace root. See lspProviders.ts → toLspUri().
    const workspaceRoot = useMemo(() => {
        if (!activeFile) return undefined;
        const node = useFileTreeStore.getState().getNode(treeKey(activeFile.agentId, activeFile.workspaceId, ""));
        return isReadyNode(node) ? node.root : undefined;
    }, [activeFile]);

    // Determine the active language for LSP — preview-mode and virtual
    // diff/log tabs don't need LSP.
    const lspLanguage =
        activeFile && activeFile.mode === "edit" && activeFile.kind === "file"
            ? activeFile.language
            : null;

    // Compute the set of all languages open in EDIT tabs (for pool lifecycle).
    // Preview-mode tabs are excluded — they are read-only and don't need LSP.
    const openLanguages = useMemo(() => {
        const langs = new Set<string>();
        for (const file of openFiles) {
            if (file.mode === "edit" && file.kind === "file" && file.language && !file.loading)
                langs.add(file.language);
        }
        return langs;
    }, [openFiles]);

    // LSP pool is enabled when there is at least one open language
    const lspEnabled = openLanguages.size > 0;

    // LSP client pool — maintains connections for all open languages,
    // disconnects only after a 30s grace period once a language's last file closes.
    const { activeStatus: lspStatus, activeStatusMessage: lspStatusMessage, activeClient: lspClient } = useLspClientPool(
        lspLanguage,
        openLanguages,
        activeFile?.agentId,
        activeFile?.workspaceId,
        lspEnabled,
        workspaceRoot
    );

    // Diagnostic logging — only when key inputs change, not on every render.
    useEffect(() => {
        log.debug(
            "[LSP] FileEditorPanel — lspLanguage:", lspLanguage,
            "status:", lspStatus,
            "lspEnabled:", lspEnabled,
        );
    }, [lspLanguage, lspStatus, lspEnabled]);

    // ── editorStatusStore ────────────────────────────────────────────────
    // The Monaco selection handler writes cursor + selection straight into
    // the store, and the status footer reads them from there (see
    // `FileStatusFooter`). Writing to a store instead of local state is
    // what keeps the cursor move from re-rendering the whole editor panel.
    // See `stores/editorStatusStore.ts` for the data model.

    // Reset to idle when the active file goes away or is loading — prevents
    // a stale "Ln 42, Col 13" from the previous tab. The dep array uses
    // both `id` (file switch) and `loading` (file became ready), so this
    // fires at every meaningful transition.
    useEffect(() => {
        if (!activeFile || activeFile.loading) {
            useEditorStatusStore.getState().resetToIdle();
        }
    }, [activeFile?.id, activeFile?.loading]);

    // Reset on unmount (panel closes via `AppLayout.hasOpenFiles === false`).
    useEffect(() => {
        return () => {
            useEditorStatusStore.getState().resetToIdle();
        };
    }, []);

    // Apply a navigation queued while the editor / model was not ready yet.
    // Deferred one frame: @monaco-editor/react restores the saved view state
    // right after binding a model, which would overwrite an immediate jump.
    const applyPendingNavigation = useCallback(() => {
        const nav = pendingNavigationRef.current;
        if (!nav) return;
        pendingNavigationRef.current = null;
        requestAnimationFrame(() => {
            const ed = editorRef.current;
            if (!ed) return;
            const currentModel = ed.getModel();
            const lineCount = currentModel ? currentModel.getLineCount() : nav.line;
            const safeLine = Math.min(Math.max(nav.line, 1), lineCount);
            ed.setPosition({ lineNumber: safeLine, column: nav.column });
            ed.revealLineInCenter(safeLine);
            flashSearchHitLine(ed, safeLine);
            if (nav.endColumn !== undefined) {
                ed.setSelection({
                    startLineNumber: safeLine,
                    startColumn: nav.column,
                    endLineNumber: nav.endLineNumber ?? safeLine,
                    endColumn: nav.endColumn,
                });
                ed.revealRangeInCenter({
                    startLineNumber: safeLine,
                    startColumn: nav.column,
                    endLineNumber: nav.endLineNumber ?? safeLine,
                    endColumn: nav.endColumn,
                });
            }
            log.debug(`[FileEditorPanel] deferred navigation applied to line: ${safeLine}`);
        });
    }, []);

    // Jump to cursorLine when search result navigates to a file.
    // Must handle two cases:
    //   1. File already active → same model, navigate directly.
    //   2. New file (loading) → model not yet switched; defer via
    //      pendingNavigationRef so onDidChangeModel applies it.
    // `loading` is a dep so the jump waits for the content: revealing a line
    // in a not-yet-filled model clamps to line 1 and would be lost.
    useEffect(() => {
        const line = activeFile?.cursorLine;
        if (!line || activeFile!.loading) return;
        // Doc tabs use TipTap — handled by the doc-search effect below.
        if (activeFile!.kind === "doc") return;

        const ed = editorRef.current;
        let sameModel = false;
        if (ed) {
            const model = ed.getModel();
            if (model) {
                const modelPath = model.uri.path.replace(/^\/+/, "");
                sameModel = modelPath === activeFile!.relPath;
            }
        }

        if (sameModel) {
            // Editor already has the right model — navigate immediately.
            ed!.revealLineInCenter(line);
            ed!.setPosition({ lineNumber: line, column: 1 });
            flashSearchHitLine(ed!, line);
        } else {
            // Model hasn't switched yet (or editor not mounted) —
            // defer to onDidChangeModel, or to the editor mount when Monaco
            // creates the editor with the target model already bound.
            pendingNavigationRef.current = { line, column: 1 };
        }

        // Clear cursorLine so re-renders don't re-jump
        useFileEditorStore.setState((state) => ({
            openFiles: state.openFiles.map((f) =>
                f.id === activeFile!.id ? { ...f, cursorLine: undefined } : f,
            ),
        }));
    }, [activeFile?.id, activeFile?.cursorLine, activeFile?.loading]);

    // Doc-library content / vector search: TipTap jump + flash.
    const docEditorRef = useRef<unknown>(null);
    useEffect(() => {
        if (activeFile?.kind !== "doc") return;
        const line = activeFile.cursorLine;
        const matchText = activeFile.searchMatchText;
        if ((!line && !matchText) || activeFile.loading) return;
        const ed = docEditorRef.current;
        if (!ed) return;
        void import("../doc/docSearchHitFlash").then(({ flashDocSearchHit }) => {
            flashDocSearchHit(ed as never, { line, matchText });
        });
        useFileEditorStore.setState((state) => ({
            openFiles: state.openFiles.map((f) =>
                f.id === activeFile.id
                    ? { ...f, cursorLine: undefined, searchMatchText: undefined }
                    : f,
            ),
        }));
    }, [
        activeFile?.id,
        activeFile?.kind,
        activeFile?.cursorLine,
        activeFile?.searchMatchText,
        activeFile?.loading,
    ]);

    // Determine Monaco theme based on app theme.
    // For "system" mode we read `osTheme` from the settings store, which
    // stays in sync with macOS appearance via a matchMedia listener
    // registered once in the store (see settingsStore.ts). This avoids
    // each component registering its own listener.
    const osTheme = useSettingsStore((s) => s.osTheme);
    const isDarkSurface = theme === "dark" || (theme === "system" && osTheme === "dark");

    // The document surface — Monaco's `editor.background` — is the same
    // `--color-editor-canvas` the preview pane paints, so one theme pack tints
    // both. Monaco's built-in `vs`/`vs-dark` carry hardcoded #FFFFFF/#1E1E1E and
    // are invisible to packs; sourcing the editor from the token is what lets
    // the tab strip read the token too instead of matching the editor's literal.
    //
    // Registered imperatively rather than only through the `theme` prop: child
    // effects run before this component's, so the wrapper's own `setTheme(newName)`
    // can land before the name is defined. Applying the theme here as well makes
    // the repaint deterministic.
    const [surfaceTheme, setSurfaceTheme] = useState<string | null>(lastSurfaceThemeName);
    const [themePackId, setThemePackId] = useState(getActiveThemePack);

    useEffect(() => subscribeThemePacks(() => setThemePackId(getActiveThemePack())), []);

    useEffect(() => {
        let cancelled = false;
        // Already loaded by lib/monacoBootstrap; the dynamic import is just how
        // this module reaches the instance without a mount callback, so a pane
        // that only ever shows the diff view still gets a tinted surface.
        import("monaco-editor")
            .then(({ editor }) => {
                if (cancelled) return;
                const name = ensureSurfaceTheme(editor, isDarkSurface);
                setSurfaceTheme(name);
                editor.setTheme(name);
            })
            // The chunk may never arrive — a test that mounts the panel
            // without stubbing monaco, a torn-down jsdom environment, or a
            // failed network fetch for the chunk. Left floating, that
            // rejection surfaces *after* teardown and fails the whole run
            // ("Vitest caught N unhandled errors") even though every test
            // passed, which is how `web (desktop)` went red on CI. It is not
            // fatal: `resolvedMonacoTheme` below already falls back to the
            // matching built-in theme, which is the correct paint.
            .catch((err) => {
                if (cancelled) return;
                log.warn("[editor] monaco surface theme unavailable:", err);
            });
        return () => { cancelled = true; };
    }, [isDarkSurface, themePackId]);

    // Until the surface theme is registered, the matching built-in is the
    // closest correct paint — #FFFFFF/#1E1E1E are exactly its own values.
    const resolvedMonacoTheme = surfaceTheme ?? (isDarkSurface ? "vs-dark" : "vs");

    // Compute Monaco editor font size in pixels from global fontSize (rem-based).
    // Root font size is 16px by browser default, so fontSize rem * 16 = px.
    const editorFontSize = useMemo(() => Math.round(fontSize * 16), [fontSize]);

    const handleEditorMount: OnMount = useCallback((editor, monaco) => {
        editorRef.current = editor;
        monacoRef.current = monaco;
        // Track cursor position + selection + "Add to Chat" button position
        editor.onDidChangeCursorSelection((e) => {
            // Write cursor + selection straight to the cross-component
            // status store so the global-bar <FileStatusCluster> sees
            // every selection change without an intermediate local
            // useState. PR-3 removed the per-file status bar that used
            // to be the only consumer of these locals.
            const { setCursor, setSelectedCount } = useEditorStatusStore.getState();
            setCursor({
                line: e.selection.positionLineNumber,
                column: e.selection.positionColumn,
            });
            // Sync selection count and "Add to Chat" button
            const sel = e.selection;
            if (sel && !sel.isEmpty()) {
                const model = editor.getModel();
                if (model) {
                    setSelectedCount(model.getValueInRange(sel).length);
                    setSelectionRange({
                        startLine: sel.startLineNumber,
                        endLine: sel.endLineNumber,
                    });
                    // Position the floating button below selection end, clamped to container
                    requestAnimationFrame(() => {
                        const ed = editorRef.current;
                        if (!ed) return;
                        const endPos = ed.getScrolledVisiblePosition({
                            lineNumber: sel.endLineNumber,
                            column: sel.endColumn,
                        });
                        if (endPos) {
                            // Button is ~120px wide; clamp left so it stays inside the editor
                            const btnWidth = 120;
                            const containerWidth = ed.getLayoutInfo().width;
                            const left = Math.max(8, Math.min(endPos.left + 20, containerWidth - btnWidth));
                            setAddToChatPos({ top: endPos.top + 18, left });
                        }
                    });
                    return;
                }
            }
            setSelectedCount(0);
            setSelectionRange(null);
            setAddToChatPos(null);
        });

        // Handle model switches — the authoritative lifecycle hook for both
        // tab switches (driven by `path` prop change) and LSP peek-widget
        // cross-file navigation (driven by ICodeEditorService.openCodeEditor).
        // The Editor instance is no longer recreated per file, so this fires
        // synchronously when @monaco-editor/react calls editor.setModel().
        editor.onDidChangeModel(() => {
            const newModel = editor.getModel();
            if (!newModel) {
                log.debug("[LSP] onDidChangeModel — model is null");
                return;
            }

            // Only process file:// URIs — ignore inmemory://, output://, etc.
            const scheme = newModel.uri.scheme;
            if (scheme !== 'file') {
                log.debug("[LSP] onDidChangeModel — ignoring non-file model:", newModel.uri.toString());
                return;
            }

            // The model's URI path is the relative path (e.g. "core/runtime/src/foo.rs")
            const relPath = newModel.uri.path.replace(/^\/+/, "");
            log.debug("[LSP] onDidChangeModel — new relPath:", relPath, "uri:", newModel.uri.toString());

            // Restore previously saved view state for this model unless a
            // pending navigation will override it below.
            if (!pendingNavigationRef.current) {
                const savedState = viewStatesRef.current.get(relPath);
                if (savedState) {
                    // eslint-disable-next-line @typescript-eslint/no-explicit-any
                    editor.restoreViewState(savedState as any);
                }
            }

            // Apply pending cross-file navigation (takes priority over restored view state).
            applyPendingNavigation();

            // Sync store active file when the model switch was triggered by
            // Monaco internals (peek widget) rather than React state. If the
            // store's active file already matches relPath, this is a no-op.
            const store = useFileEditorStore.getState();
            const activeFile = store.openFiles.find((f) => f.id === store.activeFileId);
            if (activeFile && activeFile.relPath === relPath) {
                log.debug("[LSP] onDidChangeModel — same file as active, skipping store sync");
                return;
            }

            const existingFile = store.openFiles.find((f) => f.relPath === relPath);
            if (existingFile) {
                log.debug("[LSP] onDidChangeModel — activating existing tab:", existingFile.id);
                store.setActiveFile(existingFile.id);
                return;
            }

            // The file isn't open — it must be a model created by ensureModelsForUris
            // for LSP cross-file reference preview. Open it via the store, which
            // re-uses the existing model content (already fetched).
            if (activeFile) {
                log.debug("[LSP] onDidChangeModel — cross-file navigation, opening:", relPath);
                void store.openFile(activeFile.agentId, activeFile.workspaceId, relPath);
            }
        });

        // Ctrl+S / Cmd+S to save
        editor.addCommand(
            // eslint-disable-next-line no-bitwise
            2048 | 49, // KeyMod.CtrlCmd | KeyCode.KeyS
            () => {
                const currentId = useFileEditorStore.getState().activeFileId;
                if (currentId) void saveFile(currentId);
            },
        );

        // GFM table cell navigation (Tab / Shift+Tab) — shared with the doc
        // editor (editorAid + tableAid). The Editor is a singleton reused
        // across all files (models switch via the `path` prop), so the
        // languageId filter keeps default Tab behavior for non-markdown
        // models. No dispose needed: commands die with the editor instance.
        registerMarkdownTableNavigation(editor, monaco, { languageId: "markdown" });

        // Ctrl+P / Cmd+P — Go to File (Monaco QuickInput-style palette).
        // Monaco standalone has no built-in "Go to File" provider and
        // IQuickInputService is not accessible from the editor's local DI
        // container, so we render a custom React component that replicates
        // the QuickInput visual style (same colors, typography, layout).
        // KeyCode.KeyP = 46 in monaco-editor 0.55.x (NOT 80).
        editor.addCommand(
            // eslint-disable-next-line no-bitwise
            2048 | 46, // KeyMod.CtrlCmd | KeyCode.KeyP
            () => {
                setShowGoToFile(true);
            },
        );

        // Ctrl+Shift+P / Cmd+Shift+P — Command Palette (Go to File).
        // In VS Code this opens the Command Palette; here we reuse the
        // GoToFilePalette since a dedicated command palette doesn't exist yet.
        // Without this, the event bubbles to the browser and triggers Print.
        // KeyCode.KeyP = 46 in monaco-editor 0.55.x.
        editor.addAction({
            id: "acowork.commandPalette",
            label: "Command Palette",
            keybindings: [
                // eslint-disable-next-line no-bitwise
                monaco.KeyMod.CtrlCmd | monaco.KeyMod.Shift | monaco.KeyCode.KeyP,
            ],
            run: () => {
                setShowGoToFile(true);
            },
        });

        // Ctrl+Shift+F / Cmd+Shift+F — Global search (ADR-081). The old
        // editor-internal GlobalSearchPanel was merged into the app-wide
        // GlobalSearchDialog (文件 tab uses the same ripgrep backend). Monaco
        // intercepts the combo while the editor is focused; AppLayout's
        // window-level keydown covers everywhere else — both open the same
        // dialog via searchStore.
        // KeyCode.KeyF = 33 in monaco-editor 0.55.x.
        // Use addAction (not addCommand) to ensure the keybinding overrides
        // any built-in Monaco action that may silently consume the event.
        editor.addAction({
            id: "acowork.globalSearch",
            label: "Global Search",
            keybindings: [
                // eslint-disable-next-line no-bitwise
                monaco.KeyMod.CtrlCmd | monaco.KeyMod.Shift | monaco.KeyCode.KeyF,
            ],
            run: () => {
                useSearchStore.getState().openDialog();
            },
        });

        // Ctrl+T / Cmd+T — Go to Symbol in Workspace (LSP workspace/symbol).
        // Mirrors VS Code's Ctrl+T exactly: opens a `#`-prefixed input box
        // backed by LSP semantic search (functions, classes, variables, …).
        // KeyCode.KeyT = 44 in monaco-editor 0.55.x.
        // Note: also intercept Ctrl+Shift+T via the same action to avoid
        // browser re-opening of recently-closed tabs.
        editor.addAction({
            id: "acowork.symbolSearch",
            label: "Go to Symbol in Workspace",
            keybindings: [
                // eslint-disable-next-line no-bitwise
                monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyT,
            ],
            run: () => {
                log.debug("[SymbolSearch] addAction fired — opening panel");
                setShowSymbolSearch(true);
            },
        });

        // ── Override ICodeEditorService.openCodeEditor ───────────────
        // In Monaco standalone, the default ICodeEditorService.openCodeEditor()
        // can only navigate within the same file. For cross-file navigation
        // (from LSP peek widgets like definition/references), it returns null.
        // We override it to detect cross-file navigation and switch the
        // active file in the store, which causes the editor to remount via
        // key={activeFile.id} with the target file loaded.
        if (!codeEditorOverriddenRef.current) {
            // Diagnostic: inspect what internal services are available
            const editorAny = editor as any;
            const svcKeys = Object.keys(editorAny).filter(k => k.toLowerCase().includes("service") || k.toLowerCase().includes("codeeditor"));
            // Use console.warn so it stands out in the console
            log.warn("[LSP] ═══ Editor internal service keys:", svcKeys);
            log.warn("[LSP] ═══ _codeEditorService:", !!editorAny._codeEditorService,
                "openCodeEditor:", !!editorAny._codeEditorService?.openCodeEditor);
            log.warn("[LSP] ═══ _instantiationService:", !!editorAny._instantiationService);

            let codeEditorSvc = editorAny._codeEditorService;

            // Fallback: try to get ICodeEditorService via _instantiationService
            if (!codeEditorSvc && editorAny._instantiationService) {
                try {
                    const instSvc = editorAny._instantiationService;
                    // Try common service access patterns
                    if (typeof instSvc.invokeFunction === "function") {
                        codeEditorSvc = instSvc.invokeFunction((accessor: any) => {
                            // Try known service IDs
                            for (const id of ["codeEditorService", "ICodeEditorService", "codeEditor"]) {
                                try { return accessor.get(id); } catch { /* skip */ }
                            }
                            return null;
                        });
                        log.debug("[LSP] _instantiationService lookup result:", !!codeEditorSvc);
                    }
                } catch (e) {
                    log.warn("[LSP] _instantiationService lookup failed:", e);
                }
            }

            if (codeEditorSvc?.openCodeEditor) {
                const originalOpenCodeEditor = codeEditorSvc.openCodeEditor.bind(codeEditorSvc);
                codeEditorSvc.openCodeEditor = async (
                    // eslint-disable-next-line @typescript-eslint/no-explicit-any
                    input: any,
                    // eslint-disable-next-line @typescript-eslint/no-explicit-any
                    source: any
                    // eslint-disable-next-line @typescript-eslint/no-explicit-any
                ): Promise<any> => {
                    log.debug("[LSP] openCodeEditor — input.resource:", input?.resource?.toString(),
                        "selection:", JSON.stringify(input?.options?.selection));

                    // Try default behavior first (same-file navigation)
                    const result = await originalOpenCodeEditor(input, source);
                    if (result) {
                        // Same-file navigation — Monaco's default handler returned
                        // an editor, but it may not correctly apply position/selection
                        // for subsequent navigations within the same file. We must
                        // explicitly apply the selection to ensure the cursor moves.
                        const selection = input?.options?.selection;
                        if (selection && editorRef.current) {
                            const pos = { lineNumber: selection.startLineNumber, column: selection.startColumn };
                            editorRef.current.setPosition(pos);
                            editorRef.current.revealLineInCenter(pos.lineNumber);
                            // If selection has an end range, set the full selection
                            if (selection.endLineNumber && selection.endColumn) {
                                editorRef.current.setSelection({
                                    startLineNumber: selection.startLineNumber,
                                    startColumn: selection.startColumn,
                                    endLineNumber: selection.endLineNumber,
                                    endColumn: selection.endColumn,
                                });
                            }
                            log.debug(`[LSP] openCodeEditor — same-file nav, applied selection to line: ${pos.lineNumber}`);
                        } else {
                            log.debug("[LSP] openCodeEditor — default handled it (same file, no selection to apply)");
                        }
                        return result;
                    }

                    // Cross-file navigation: the default service couldn't handle it
                    const targetUri = input?.resource;
                    const selection = input?.options?.selection;
                    if (!targetUri) {
                        log.warn("[LSP] openCodeEditor — no target URI, giving up");
                        return null;
                    }

                    // Not a file URI — let Monaco handle natively (inmemory://, output://, etc.)
                    if (targetUri.scheme !== 'file') {
                        log.debug("[LSP] openCodeEditor — ignoring non-file URI:", targetUri.toString());
                        return null;
                    }

                    // Extract relPath from model URI (e.g. file:///core/.../foo.rs → core/.../foo.rs)
                    const relPath = targetUri.path.replace(/^\/+/, "");
                    log.debug("[LSP] openCodeEditor — cross-file navigation to:", relPath);

                    // Check if the target file is already the active file — in this
                    // case setActiveFile() won't change the model, so onDidChangeModel
                    // won't fire and pendingNavigationRef won't be consumed. We must
                    // apply the position directly.
                    const store = useFileEditorStore.getState();
                    const currentActiveFile = store.openFiles.find((f) => f.id === store.activeFileId);
                    if (currentActiveFile && currentActiveFile.relPath === relPath) {
                        // Target is already the active file — defer position application
                        // to avoid being overridden by any internal Monaco state restore.
                        if (selection) {
                            const sel = selection;
                            requestAnimationFrame(() => {
                                const ed = editorRef.current;
                                if (!ed) return;
                                const pos = { lineNumber: sel.startLineNumber, column: sel.startColumn };
                                ed.setPosition(pos);
                                ed.revealLineInCenter(pos.lineNumber);
                                if (sel.endLineNumber && sel.endColumn) {
                                    ed.setSelection({
                                        startLineNumber: sel.startLineNumber,
                                        startColumn: sel.startColumn,
                                        endLineNumber: sel.endLineNumber,
                                        endColumn: sel.endColumn,
                                    });
                                    ed.revealRangeInCenter({
                                        startLineNumber: sel.startLineNumber,
                                        startColumn: sel.startColumn,
                                        endLineNumber: sel.endLineNumber,
                                        endColumn: sel.endColumn,
                                    });
                                }
                                log.debug(`[LSP] openCodeEditor — deferred navigation applied (same file) to line: ${pos.lineNumber}`);
                            });
                        }
                        return editorRef.current ?? null;
                    }

                    // Store target position for applying after model switch
                    if (selection) {
                        pendingNavigationRef.current = {
                            line: selection.startLineNumber,
                            column: selection.startColumn,
                            endLineNumber: selection.endLineNumber,
                            endColumn: selection.endColumn,
                        };
                    }

                    // Switch to the target file
                    const existingFile = store.openFiles.find((f) => f.relPath === relPath);

                    if (existingFile) {
                        log.debug("[LSP] openCodeEditor — activating existing tab:", existingFile.id);
                        store.setActiveFile(existingFile.id);
                    } else {
                        if (currentActiveFile) {
                            // Check if a Monaco model already exists for this file
                            // (created by ensureModelsForUris). If so, reuse its
                            // content to avoid a second fetch and ensure the line
                            // numbers match the reference locations.
                            const monacoInst = monacoRef.current;
                            const targetMonacoUri = monacoInst?.Uri.parse(relPath);
                            const existingModel = targetMonacoUri
                                ? monacoInst!.editor.getModel(targetMonacoUri)
                                : null;

                            if (existingModel && monacoInst) {
                                const content = existingModel.getValue();
                                const lang = existingModel.getLanguageId();
                                log.debug("[LSP] openCodeEditor — reusing model content, lines:", content.split("\n").length);
                                store.openFileWithContent(
                                    currentActiveFile.agentId, currentActiveFile.workspaceId,
                                    relPath, content, lang
                                );
                            } else {
                                log.debug("[LSP] openCodeEditor — opening new file (fetch):", relPath);
                                void store.openFile(currentActiveFile.agentId, currentActiveFile.workspaceId, relPath);
                            }
                        }
                    }

                    return null; // We handled navigation via React state
                };
                codeEditorOverriddenRef.current = true;
                log.warn("[LSP] ═══ ICodeEditorService.openCodeEditor OVERRIDDEN — cross-file navigation enabled");
            } else {
                log.warn("[LSP] ═══ Could not access _codeEditorService — cross-file navigation won't work");
            }
        }

        // Note: handleEditorMount only runs once now (Editor is no longer keyed
        // by activeFile.id), so all listeners and the openCodeEditor override
        // above are registered exactly once for the lifetime of this panel.

        // The editor can be CREATED with the target model already bound — this
        // is what happens the first time a file is opened from a chat link with
        // a `#L42` anchor: the panel mounts lazily and Monaco finishes its
        // bootstrap after the file content has arrived, so `editor.create()`
        // binds the model directly. @monaco-editor/react only calls setModel()
        // when the `path` prop CHANGES, so onDidChangeModel never fires for that
        // first bind and a navigation queued behind the loading spinner would
        // be dropped — the file opened at line 1 until you clicked again.
        const mountModel = editor.getModel();
        if (mountModel && mountModel.uri.scheme === "file") {
            const mountRelPath = mountModel.uri.path.replace(/^\/+/, "");
            const store = useFileEditorStore.getState();
            const mounted = store.openFiles.find((f) => f.id === store.activeFileId);
            if (mounted && !mounted.loading && mounted.relPath === mountRelPath) {
                applyPendingNavigation();
            }
        }
    }, [saveFile, applyPendingNavigation]);

    // ── Save view state before model switch ──────────────────────────────
    // The cleanup of this effect fires during React's effect-cleanup phase,
    // BEFORE @monaco-editor/react's setup effect calls editor.setModel() with
    // the new path. At that moment the editor still has the previous model
    // bound, so saveViewState() captures the outgoing file's cursor/scroll/
    // selection state. We restore it inside onDidChangeModel when the model
    // switches back.
    const activeReadyRelPath = activeFile && !activeFile.loading ? activeFile.relPath : undefined;
    useEffect(() => {
        return () => {
            if (editorRef.current && activeReadyRelPath) {
                const state = editorRef.current.saveViewState();
                if (state) {
                    viewStatesRef.current.set(activeReadyRelPath, state);
                }
            }
        };
    }, [activeReadyRelPath]);

    // ── Document Tracker lifecycle (bound to workspaceRoot) ────────────
    useEffect(() => {
        if (workspaceRoot) {
            documentTrackerRef.current = new LspDocumentTracker(workspaceRoot);
        }
        return () => {
            documentTrackerRef.current?.dispose(lspClient ?? null);
            documentTrackerRef.current = null;
        };
    }, [workspaceRoot]);

    // ── Track open documents via LspDocumentTracker ──────────────────────
    // When the editor mounts a new file (tab switch or cross-file navigation),
    // notify the LSP server via the tracker. Also handles LSP client
    // reconnection by re-opening all previously tracked documents.
    useEffect(() => {
        if (!lspClient || !workspaceRoot || !activeFile || activeFile.loading) return;
        if (!monacoRef.current) return;
        const tracker = documentTrackerRef.current;
        if (!tracker) return;

        // Detect LSP client reconnection — re-open all tracked documents
        if (prevLspClientRef.current !== null && prevLspClientRef.current !== lspClient) {
            log.debug("[LSP] DocumentTracker: client reconnected, re-opening all tracked docs");
            tracker.reopenAll(lspClient, monacoRef.current);
        }
        prevLspClientRef.current = lspClient;

        // Track the current active model as open
        const relPath = activeFile.relPath;
        const monacoUri = monacoRef.current.Uri.parse(relPath);
        const model = monacoRef.current.editor.getModel(monacoUri);
        if (model) {
            tracker.trackOpen(lspClient, model);
        }
    }, [activeFile, lspClient, workspaceRoot]);

    // ── Unpin opened tabs from the preview-model LRU pool ───────────────
    // Any file currently shown in a tab must not be LRU-evicted by
    // ensureModelsForUris peek-widget activity. Unpin them here so the
    // pool only tracks transient preview models.
    useEffect(() => {
        const monacoInst = monacoRef.current;
        if (!monacoInst) return;
        for (const f of openFiles) {
            const uriStr = monacoInst.Uri.parse(f.relPath).toString();
            unpinPreviewModel(uriStr);
        }
    }, [openFiles]);

    // ── Native preview browser event bridge (ADR-118) ───────────────────
    // Installed once, here: `preview://state` / `preview://new-window` are
    // process-wide events, and this component owns the tab list that decides
    // which session belongs to which tab.
    usePreviewBridge(activeFile?.agentId ?? null);

    // A parked preview webview is a native surface with no React owner once this
    // panel is gone: nothing could ever show or close it again. Closing all here
    // is the only place that knows "the tab strip itself disappeared".
    useEffect(() => {
        return () => {
            void closeAllPreviews().catch(() => {});
            usePreviewSessionStore.getState().reset();
        };
    }, []);

    // ── Register file disposer with fileEditorStore ──────────────────────
    //
    // The store calls this disposer once per removed file BEFORE mutating
    // openFiles[]. It handles Monaco TextModel release (which the store
    // itself cannot do -- it has no Monaco reference) plus LSP didClose.
    //
    // Pre-registration, every caller of closeFile / closeOthers /
    // closeAllFiles had to remember to do its own cleanup, and at least
    // one caller (workspaceFsEvents reacting to a disk-delete) forgot --
    // leaking TextModels in monaco.editor.getModels().
    useEffect(() => {
        const unregister = registerFileDisposer((file) => {
            const monacoInst = monacoRef.current;
            // 1. LSP didClose -- only if the document is actually tracked
            //    AND the LSP client is still alive for the right workspace.
            if (lspClient && monacoInst && documentTrackerRef.current && file.kind === "file") {
                const uri = monacoInst.Uri.parse(file.relPath);
                const model = monacoInst.editor.getModel(uri);
                if (model) {
                    documentTrackerRef.current.trackClose(lspClient, model);
                }
            }
            // 2. Monaco TextModel disposal -- no-op if already disposed
            //    by another path.
            if (monacoInst && file.kind === "file") {
                disposeModelForFile(monacoInst, file.relPath);
            }
            // 3. Per-file view-state cleanup -- cursor/scroll position
            //    for a closed file is meaningless after this point.
            viewStatesRef.current.delete(file.relPath);
            // 4. Native preview surface (ADR-118) -- a closed tab owns no
            //    webview. Without this the webview would linger as a native
            //    surface the UI can no longer address, until LRU eviction.
            const previewLabel = usePreviewSessionStore.getState().labels[file.id];
            if (previewLabel) {
                void closePreview(previewLabel).catch(() => {});
                usePreviewSessionStore.getState().detach(file.id);
            }
        });
        return unregister;
    }, [lspClient]);

    // ── LSP providers registration ──────────────────────────────────────

    useEffect(() => {
        // Unregister previous providers
        if (lspProvidersRef.current) {
            lspProvidersRef.current.dispose();
            lspProvidersRef.current = null;
        }

        // Register providers when both monaco and LSP client are ready
        if (monacoRef.current && lspClient && lspLanguage && workspaceRoot && activeFile) {
            try {
                log.debug("[LSP] Registering providers for:", lspLanguage, "client:", !!lspClient);
                lspProvidersRef.current = registerLspProviders(monacoRef.current, {
                    client: lspClient,
                    language: lspLanguage,
                    workspaceRoot,
                    agentId: activeFile.agentId,
                    workspaceId: activeFile.workspaceId,
                });
            } catch (err) {
                log.warn("[LSP] Failed to register providers:", err);
            }
        } else {
            log.debug("[LSP] Skipping provider registration — monaco:", !!monacoRef.current, "client:", !!lspClient, "language:", lspLanguage);
        }

        return () => {
            if (lspProvidersRef.current) {
                lspProvidersRef.current.dispose();
                lspProvidersRef.current = null;
            }
        };
    }, [lspClient, lspLanguage]);

    /** Add selected lines to chat context */
    const handleAddSelectionToChat = useCallback(() => {
        const agentId = selectedAgentId;
        if (!agentId || !activeFile || !selectionRange) return;
        // Defensive: refuse to attach a file owned by a different agent or
        // workspace. The button is hidden by `addToChatDisabledReason` in
        // the UI, but a programmatic invocation (or a stale closure) could
        // still land here. Returning silently is correct — the UI already
        // surfaced the reason via `locateDisabled.<reason>` tooltip text.
        if (activeFile.agentId !== agentId) {
            log.warn(
                "[FileEditor] Add to Chat refused: file belongs to a different agent",
                { fileAgent: activeFile.agentId, selectedAgent: agentId },
            );
            return;
        }
        const { startLine, endLine } = selectionRange;
        const lineLabel = startLine === endLine ? `L${startLine}` : `L${startLine}-L${endLine}`;
        // Resolve absolute path from tree root
        const workspaceRoot = getCachedWorkspaceRoot(agentId, activeFile.workspaceId);
        const absPath = workspaceRoot ? `${workspaceRoot}/${activeFile.relPath}` : activeFile.relPath;
        attachWorkspaceRef(addToChatTarget, {
            id: `${agentId}:${activeFile.relPath}:${startLine}:${endLine}`,
            type: "selection",
            name: `${activeFile.relPath.split("/").pop() || activeFile.relPath} ${lineLabel}`,
            absPath,
            startLine,
            endLine,
        });
    }, [selectedAgentId, activeFile, selectionRange, addToChatTarget]);

    // ── Image preview → chat ─────────────────────────────────────────
    // The prompt text is built HERE, not in `ImageViewer`: it names the file
    // the coordinates belong to, and only the panel knows the workspace-
    // relative path the agent's own tools resolve. `relPath` (not the
    // basename) because that is what those tools address.
    const handleImageAddPointToChat = useCallback(
        (point: ImagePoint) => {
            if (!activeFile) return;
            insertIntoChatComposer(
                t("fileEditor.imageViewer.pointPrompt", {
                    path: sourceRelPath(activeFile),
                    x: point.x,
                    y: point.y,
                }),
            );
        },
        [activeFile, t],
    );

    /**
     * Cropped region: attach the pixels AND say where they came from. The crop
     * alone would leave the agent unable to map what it sees back onto the
     * source image it is asked to edit.
     */
    const handleImageAddRegionToChat = useCallback(
        (file: File, region: ImageRect) => {
            if (!activeFile) return;
            attachImageToChatComposer(file);
            insertIntoChatComposer(
                t("fileEditor.imageViewer.regionPrompt", {
                    path: sourceRelPath(activeFile),
                    x: region.x,
                    y: region.y,
                    x2: region.x + region.width - 1,
                    y2: region.y + region.height - 1,
                    width: region.width,
                    height: region.height,
                }),
            );
        },
        [activeFile, t],
    );

    /**
     * A cropped PDF PAGE, attached as the image it is. No pixel coordinates
     * accompany it — unlike a bitmap, whose pixels ARE the file, a PDF page's
     * pixels are a product of this one rasterisation and cannot be mapped back
     * into the source, so quoting them would only mislead the agent. The page
     * number is the one locator that does survive the round trip.
     */
    const handlePdfAddRegionToChat = useCallback(
        (file: File, info: { page: number }) => {
            if (!activeFile) return;
            attachImageToChatComposer(file);
            insertIntoChatComposer(
                t("fileEditor.pdfViewer.regionPrompt", {
                    path: sourceRelPath(activeFile),
                    page: info.page,
                }),
            );
        },
        [activeFile, t],
    );

    /**
     * The whole document, as the PDF the user was looking at. The prompt names
     * the SOURCE path twice on purpose: the agent is being handed a rendered
     * export, and has to know that what it must edit is the file in the
     * workspace — not the attachment it is reading.
     */
    const handlePdfAddDocumentToChat = useCallback(
        (file: File) => {
            if (!activeFile) return;
            attachFileToChatComposer(file);
            insertIntoChatComposer(
                t("fileEditor.pdfViewer.documentPrompt", {
                    path: sourceRelPath(activeFile),
                }),
            );
        },
        [activeFile, t],
    );

    /** The one hand-off object every document viewer gets, so the disabled
     *  rule and the path cannot drift from what the image viewer is told. */
    const docChat = useMemo<DocChatHandoff>(
        () => ({
            addToChatDisabledTitle,
            onAddRegionToChat: handlePdfAddRegionToChat,
            onAddDocumentToChat: handlePdfAddDocumentToChat,
        }),
        [addToChatDisabledTitle, handlePdfAddRegionToChat, handlePdfAddDocumentToChat],
    );

    const handleEditorChange = useCallback((value: string | undefined) => {
        if (value === undefined) return;
        const currentId = useFileEditorStore.getState().activeFileId;
        if (currentId) updateContent(currentId, value);
    }, [updateContent]);

    const handleClose = useCallback((e: React.MouseEvent, file: OpenFile) => {
        e.stopPropagation();
        if (file.dirty) {
            setClosingFileId(file.id);
            return;
        }
        // The registered file disposer handles LSP didClose + Monaco
        // TextModel disposal automatically when closeFile runs.
        closeFile(file.id);
    }, [closeFile]);

    const confirmClose = useCallback(() => {
        if (!closingFileId) return;
        // The registered file disposer handles LSP didClose + Monaco TextModel
        // disposal automatically when closeFile runs (with force=true).
        closeFile(closingFileId, true);
        setClosingFileId(null);
    }, [closingFileId, closeFile]);

    // ── Tab right-click menu (VSCode-style: Close / Close Others / Close All) ──

    const handleTabContextMenu = useCallback((e: React.MouseEvent, file: OpenFile) => {
        tabMenu.openAt(e, { fileId: file.id });
    }, [tabMenu]);

    // ── Tab right-click menu actions ──────────────────────────────────

    /**
     * Attach a workspace file (the one represented by the right-clicked tab) to
     * the active chat session's attached-context list. Mirrors the workspace
     * tree's "Add to Chat" handler so both surfaces share the same payload shape.
     *
     * URL-preview tabs (kind === "url") are skipped — they have no workspace
     * relPath/absPath to attach.
     */
    const handleTabAddToChat = useCallback((file: OpenFile) => {
        if (file.kind !== "file") return;
        const agentId = selectedAgentId;
        if (!agentId) return;
        // Defensive: refuse to attach a file owned by a different agent.
        // Right-click menu disables the item via `canAddToChat`, but we
        // double-check here in case of a stale closure or a direct call
        // path that bypasses the menu.
        if (file.agentId !== agentId) {
            log.warn(
                "[FileEditor] Tab Add to Chat refused: file belongs to a different agent",
                { fileAgent: file.agentId, selectedAgent: agentId },
            );
            return;
        }
        // Resolve absolute path the same way as the floating selection addToChat.
        const root = getCachedWorkspaceRoot(agentId, file.workspaceId);
        const absPath = root ? `${root}/${file.relPath}` : file.relPath;
        attachWorkspaceRef(addToChatTarget, {
            id: `${agentId}:${file.relPath}`,
            type: "file",
            name: file.fileName,
            absPath,
        });
    }, [selectedAgentId, addToChatTarget]);

    /**
     * Re-fetch the right-clicked tab's content from its source of record,
     * replacing both the displayed content and the originalContent baseline.
     *
     * - Workspace files (`kind === "file"`): this silently discards any local
     *   edits — for dirty files we ask for confirmation first (matching the
     *   FileTree delete-confirm fallback pattern) to avoid surprising the user.
     * - Doc-service tabs (`kind === "doc"`): same dirty confirm for Markdown;
     *   imported entries never dirty. Re-reads the body or invalidates the
     *   byte cache and bumps `previewSeq`.
     */
    const handleTabRefresh = useCallback(async (file: OpenFile) => {
        if (file.kind === "doc") {
            if (file.dirty) {
                const confirmed = window.confirm(
                    `This document has unsaved changes. Discard and reload?`,
                );
                if (!confirmed) return;
            }
            await refreshDoc(file.id);
            return;
        }
        if (file.kind !== "file" || file.loading) return;
        if (file.dirty) {
            const confirmed = window.confirm(
                `This file has unsaved changes. Discard and reload from disk?`,
            );
            if (!confirmed) return;
        }
        await refreshFile(file.id);
    }, [refreshFile, refreshDoc]);

    const handleCloseTab = useCallback((file: OpenFile) => {
        if (file.dirty) {
            // Reuse the single-file unsaved-changes dialog
            setClosingFileId(file.id);
            return;
        }
        // The registered file disposer handles disposal automatically.
        closeFile(file.id);
    }, [closeFile]);

    const handleCloseOthers = useCallback((file: OpenFile) => {
        const others = openFiles.filter((f) => f.id !== file.id);
        if (others.length === 0) return;
        // Activate the kept tab first so the surviving tab is the focused one
        // (the store will also do this, but doing it here keeps the visual
        // transition smoother and avoids intermediate focus shifts).
        setActiveFile(file.id);
        const dirtyCount = others.filter((f) => f.dirty).length;
        if (dirtyCount > 0) {
            setBatchCloseRequest({
                kind: "others",
                fileIds: others.map((f) => f.id),
                dirtyCount,
                keepFileId: file.id,
            });
            return;
        }
        // closeOthers triggers the registered file disposer for each
        // non-kept tab -- no manual cleanup needed.
        closeOthers(file.id);
    }, [openFiles, closeOthers, setActiveFile]);

    const handleCloseAll = useCallback(() => {
        if (openFiles.length === 0) return;
        const dirtyCount = openFiles.filter((f) => f.dirty).length;
        if (dirtyCount > 0) {
            setBatchCloseRequest({
                kind: "all",
                fileIds: openFiles.map((f) => f.id),
                dirtyCount,
            });
            return;
        }
        // closeAllFiles triggers the registered file disposer for every
        // tab -- no manual cleanup needed.
        closeAllFiles();
    }, [openFiles, closeAllFiles]);

    const handleTabPreview = useCallback((file: OpenFile) => {
        if (file.kind !== "file") return;
        // openPreview is idempotent: if the file is already open it activates it
        // and switches the mode in place, otherwise it opens it as a preview tab.
        openPreview(file.agentId, file.workspaceId, file.relPath);
    }, [openPreview]);

    // Switch the active tab back from image-preview mode to edit (Monaco) mode.
    // Mirrors MarkdownPreviewView's `handleOpenAsEditor` so SVG users get the
    // same double-click affordance as Markdown readers — edit the source by
    // double-clicking the rendered preview. No-op for non-file kinds (URL tabs).
    const handleImagePreviewDoubleClick = useCallback(() => {
        const file = activeFile;
        if (!file || file.kind !== "file") return;
        // openFile() is idempotent: when the tab is already open it activates
        // it and flips `mode: "preview" → "edit"` in place. See fileEditorStore.openFile.
        void openFile(file.agentId, file.workspaceId, file.relPath);
    }, [activeFile, openFile]);

    // Toggle the active tab between preview and source/edit mode.
    // Workspace files: openPreview / openFile (idempotent, no refetch).
    // Doc Markdown: setOpenFileMode (Tiptap ↔ DocMarkdownView).
    const handleTogglePreview = useCallback(() => {
        const file = activeFile;
        if (!file) return;
        if (isEditableDocTab(file)) {
            setOpenFileMode(file.id, file.mode === "preview" ? "edit" : "preview");
            return;
        }
        if (!supportsPreviewToggle(file)) return;
        if (file.mode === "preview") {
            void openFile(file.agentId, file.workspaceId, file.relPath);
        } else {
            void openPreview(file.agentId, file.workspaceId, file.relPath);
        }
    }, [activeFile, openFile, openPreview, setOpenFileMode]);

    // Tab right-click menu items. Built only when the right-clicked file
    // changes or any of the relevant gates (active agent/session, file
    // kind, loading state, mode) flip — so the disabled flags stay
    // accurate without rebuilding on every render.
    const tabMenuItems = useMemo<ContextMenuItem<{ fileId: string }>[]>(() => {
        const target = tabMenu.payload?.fileId
            ? openFiles.find((f) => f.id === tabMenu.payload!.fileId)
            : undefined;
        if (!target) return [];
        const canCloseOthers = openFiles.length > 1;
        const canCloseAll = openFiles.length > 0;
        // Add to Chat / Preview only apply to workspace files — URL-preview
        // tabs have no relPath/absPath to attach and no Gateway endpoint
        // to refetch. Refresh additionally covers doc-service previews:
        // their body/bytes come from the doc service, which another writer
        // (an agent, the doc panel) may have updated since the tab loaded.
        const showFileActions = target.kind === "file";
        const isDocTab = target.kind === "doc";
        const canAddToChat = showFileActions && addToChatDisabledReason === null;
        const canRefresh = (showFileActions || isDocTab) && !target.loading;
        // Preview is only useful for files that have a preview view
        // (Markdown / HTML / SVG), and only when the tab is currently in source
        // mode — switching preview → preview would be a no-op. SVG is included
        // because its text source is editable in Monaco while the rendered form
        // is shown in the preview branch (image mimeType `image/svg+xml`).
        // Raster images (png/jpg/gif/webp) are intentionally excluded: their
        // "source" is just the base64 blob, so a preview pane adds no value.
        const canPreview = showFileActions
            && target.mode === "edit"
            && supportsPreviewToggle(target);

        const items: ContextMenuItem<{ fileId: string }>[] = [];

        if (showFileActions) {
            items.push({
                key: "add-to-chat",
                icon: <MessageSquarePlus size={14} />,
                label: t("workspace.contextMenu.addToChat"),
                disabled: !canAddToChat,
                onClick: () => { if (canAddToChat) handleTabAddToChat(target); },
            });
        }
        if (showFileActions || isDocTab) {
            items.push({
                key: "refresh",
                icon: <RefreshCw size={14} />,
                label: t("fileEditor.refresh"),
                disabled: !canRefresh,
                onClick: () => { if (canRefresh) void handleTabRefresh(target); },
            });
            if (showFileActions) {
                items.push({
                    key: "open-preview",
                    icon: <Eye size={14} />,
                    label: t("fileEditor.openPreview"),
                    disabled: !canPreview,
                    title: canPreview ? undefined : t("fileEditor.previewDisabled"),
                    onClick: () => { if (canPreview) handleTabPreview(target); },
                });
            }
            // Close-group items below are visually separated from the
            // "view" group (Add to Chat / Refresh / Preview) by a divider.
            items.push({
                key: "close",
                icon: <X size={14} />,
                label: t("fileEditor.close"),
                dividerBefore: true,
                onClick: () => handleCloseTab(target),
            });
        } else {
            // URL-preview tabs have no "view" group — divider before close
            // would be visually orphaned, so just put the close item.
            items.push({
                key: "close",
                icon: <X size={14} />,
                label: t("fileEditor.close"),
                onClick: () => handleCloseTab(target),
            });
        }
        items.push({
            key: "close-others",
            icon: <XSquare size={14} />,
            label: t("fileEditor.closeOthers"),
            disabled: !canCloseOthers,
            onClick: () => { if (canCloseOthers) handleCloseOthers(target); },
        });
        items.push({
            key: "close-all",
            icon: <Files size={14} />,
            label: t("fileEditor.closeAll"),
            disabled: !canCloseAll,
            onClick: () => { if (canCloseAll) handleCloseAll(); },
        });
        return items;
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [
        tabMenu.payload?.fileId,
        openFiles,
        selectedAgentId,
        activeSessionId,
        addToChatTarget,
        t,
    ]);

    const confirmBatchClose = useCallback(() => {
        if (!batchCloseRequest) return;
        // Both closeAllFiles(true) and closeOthers(..., true) trigger the
        // registered file disposer for every removed file -- no pre-clean
        // pass needed.
        if (batchCloseRequest.kind === "all") {
            closeAllFiles(true);
        } else if (batchCloseRequest.kind === "others" && batchCloseRequest.keepFileId) {
            closeOthers(batchCloseRequest.keepFileId, true);
        }
        setBatchCloseRequest(null);
    }, [batchCloseRequest, closeAllFiles, closeOthers]);

    return (
        <div
            data-panel="file-editor"
            className={cn(CAPSULE_PANE_CN, "relative shrink-0 bg-right-panel")}
            // `border-box` (Tailwind preflight): the gutter comes out of the
            // pane's width, so the editor loses 16px and the pane's total
            // width — the number the layout computes — does not move.
            style={{ width, paddingRight: rightGutter }}
        >
            {/* Tab bar — reads `--color-editor-canvas`, the same token the
                preview paints and that Monaco's registered surface theme now
                resolves to, so strip, code body and rendered body are one
                panel in every theme pack and both modes.

                It used to read `bg-white dark:bg-right-panel`, hardcoded to
                Monaco's built-in `vs`/`vs-dark` values. That was written to fix
                a real seam (`right-panel` #F3F3F3 against a #FFFFFF editor) but
                it fixed it by copying the symptom: the built-ins are not
                pack-aware, so the literal pinned the strip to the default
                palette and left it white over a tinted preview. The defect was
                upstream — see components/editor/monacoSurfaceTheme.ts.

                `pt-[5px]` (not `mt-[5px]`) so the 5 px of top padding is filled
                by the tab strip's own bg rather than leaking the outer panel's
                `bg-right-panel` and reintroducing the same seam. */}
            <div className="flex bg-editor-canvas select-none px-0.5 gap-0.5 pt-[5px] border-b border-border-divider">
                <ScrollableTabBar
                    activeItemSelector={activeFileId ? `[data-file-id="${activeFileId}"]` : undefined}
                    activeItemId={activeFileId ?? undefined}
                >
                    {openFiles.map((file) => {
                        const isActive = file.id === activeFileId;
                        const isPreview = file.mode === "preview";
                        return (
                            <Tooltip
                                // A shell tab is not a path: its "file name" is
                                // the node, and `sourceRelPath` has nothing to
                                // strip. Say what the tab *is* instead.
                                content={
                                    file.kind === "shell"
                                        ? t("shell.tabTooltip", { node: file.fileName })
                                        : isPreview
                                          ? `${sourceRelPath(file)} · ${t("fileEditor.previewBadge")}`
                                          : sourceRelPath(file)
                                }
                                variant="plain"
                                key={file.id}
                            >
                                <TabItem
                                    data-file-id={file.id}
                                    onClick={() => setActiveFile(file.id)}
                                    onContextMenu={(e) => handleTabContextMenu(e, file)}
                                    active={isActive}
                                >
                                    {/* File type icon — mirrors the file tree's icon (Seti UI).
                                        URL-preview tabs (kind === "url") have no meaningful
                                        extension mapping (fileName is a hostname like "example.com"),
                                        so they fall back to a plain generic icon. */}
                                    {file.kind === "shell" ? (
                                        // ADR-130 §7.3: a shell tab is a
                                        // terminal, not a file — it gets the
                                        // terminal glyph instead of a Seti
                                        // file-type icon derived from a name
                                        // that is really a node.
                                        <SquareTerminal className="h-3 w-3 shrink-0 text-text-secondary" />
                                    ) : file.kind === "file" ? (
                                        <SetiIcon {...getFileIcon(file.fileName)} size={14} />
                                    ) : (
                                        // Generic file glyph for URL tabs — keeps alignment with
                                        // file-type tabs while signalling "not a workspace file".
                                        <FileText className="h-3 w-3 shrink-0 text-text-tertiary" />
                                    )}
                                    {/* Loading / dirty indicator. Preview-mode tabs no longer
                                        render a separate badge here — the right-side toggle button
                                        already exposes the current mode, and adding another icon
                                        next to the file-type icon would crowd the tab. */}
                                    {file.loading ? (
                                        <Loader2 className="h-3 w-3 shrink-0 animate-spin text-text-tertiary" />
                                    ) : file.dirty ? (
                                        <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-[var(--color-accent)]" />
                                    ) : null}
                                    {/* File name */}
                                    <span className="min-w-0 flex-1 truncate text-[length:var(--tab-font-size)] leading-[var(--tab-line-height)]">
                                        {file.fileName}
                                    </span>
                                    {/* Close button */}
                                    <Tooltip content={t("fileEditor.close")} variant="plain">
                                        <button
                                            onClick={(e) => handleClose(e, file)}
                                            className={cn(
                                                "shrink-0 rounded p-0.5 transition-opacity",
                                                // Hidden tabs don't reserve the X's ~20px —
                                                // it appears on hover (VS Code model). Reserving
                                                // it invisibly is what made every tab feel
                                                // half-empty once tabs stopped squashing.
                                                isActive
                                                    ? "opacity-60 hover:opacity-100 hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
                                                    : "hidden group-hover:flex opacity-60 hover:!opacity-100 hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
                                            )}
                                        >
                                            <X className="h-3 w-3" />
                                        </button>
                                    </Tooltip>
                                </TabItem>
                            </Tooltip>
                        );
                    })}
                </ScrollableTabBar>

                {/* Right-side action group: Locate-in-tree + Preview/source toggle + Save.
                    Wrapped in a single flex container so the two buttons can sit
                    flush next to each other with their own gap, while the whole
                    group keeps a right-edge margin (pr-2) away from the panel edge.
                    Each button is locked to a fixed 20×20 square (h-5 w-5 + inline-flex)
                    — without that, the parent flex container's intrinsic height
                    (~28px from py-[--tab-py] + line-height) would stretch the buttons
                    vertically, producing a tall-and-narrow hit area. */}
                <div className="flex items-center gap-1 pr-2 shrink-0">
                    {/* Locate-in-tree button — only for workspace files (not URL previews).
                        Disabled (greyed out) when the file belongs to a different agent
                        or a different workspace than the currently active session. */}
                    {/* A terminal tab has no path to reveal in the tree, and its
                        "wrong agent" tooltip would be a lie — the tab belongs
                        to a node, not to an agent. */}
                    {/* Doc tabs have no workspace path; locate belongs to the
                        Docs tree (P1). Shell tabs likewise have no path. */}
                    {activeFile && activeFile.kind !== "shell" && activeFile.kind !== "doc" && (
                        <Tooltip
                            content={locateDisabledReason
                                ? t(`fileEditor.locateDisabled.${locateDisabledReason}`)
                                : t("fileEditor.locateInTree")}
                            variant="plain"
                        >
                            <button
                                aria-label={t("fileEditor.locateInTree")}
                                onClick={handleLocateInTree}
                                disabled={locateDisabled}
                                className={cn(
                                "inline-flex items-center justify-center rounded h-6 w-6 transition-colors",
                                locateDisabled
                                    ? "text-text-secondary  cursor-not-allowed"
                                    : "text-text-tertiary hover:bg-[var(--color-accent)]/10 hover:text-text-tertiary dark:hover:bg-[var(--color-accent)]/15",
                            )}
                            >
                                <Locate className="h-3.5 w-3.5" />
                            </button>
                        </Tooltip>
                    )}

                    {/* Preview/source toggle — workspace Markdown/HTML/SVG, or
                        editable doc-service Markdown (Tiptap ↔ preview). */}
                    {activeFile && !activeFile.loading && (supportsPreviewToggle(activeFile) || isEditableDocTab(activeFile)) && (
                        <Tooltip
                            content={
                                activeFile.mode === "preview"
                                    ? t("fileEditor.showSource")
                                    : t("fileEditor.openPreview")
                            }
                            variant="plain"
                        >
                            <button
                                aria-label={
                                    activeFile.mode === "preview"
                                        ? t("fileEditor.showSource")
                                        : t("fileEditor.openPreview")
                                }
                                onClick={handleTogglePreview}
                                className="inline-flex items-center justify-center rounded h-6 w-6 transition-colors text-text-tertiary hover:bg-[var(--color-accent)]/10 hover:text-text-tertiary dark:hover:bg-[var(--color-accent)]/15"
                            >
                                {activeFile.mode === "preview" ? (
                                    <Code2 className="h-3.5 w-3.5" />
                                ) : (
                                    <Eye className="h-3.5 w-3.5" />
                                )}
                            </button>
                        </Tooltip>
                    )}

                    {/* Save button — workspace files and editable doc Markdown.
                        Disabled when not dirty / saving / preview mode. */}
                    {activeFile && !activeFile.loading && (activeFile.kind === "file" || isEditableDocTab(activeFile)) && (
                        <Tooltip
                                content={
                                    activeFile.saveError
                                        ? activeFile.saveError
                                        : activeFile.mode === "preview"
                                          ? t("fileEditor.saveDisabledPreview")
                                          : t("fileEditor.save")
                                }
                                variant="plain"
                            >
                            <button
                                onClick={() => activeFile.dirty && void saveFile(activeFile.id)}
                                disabled={!activeFile.dirty || activeFile.saving || activeFile.mode === "preview"}
                                aria-label={
                                    activeFile.saveError
                                        ? `Save failed: ${activeFile.saveError}`
                                        : activeFile.mode === "preview"
                                          ? t("fileEditor.saveDisabledPreview")
                                          : t("fileEditor.save")
                                }
                                className={cn(
                                    "inline-flex items-center justify-center rounded h-6 w-6 transition-colors",
                                    activeFile.mode === "preview"
                                        ? "text-text-secondary  cursor-not-allowed"
                                        : activeFile.saveError
                                          ? "text-danger-icon hover:bg-danger-surface-hover"
                                          : activeFile.dirty
                                            ? "text-[var(--color-accent)] hover:bg-[var(--color-accent)]/10 hover:text-text-tertiary dark:hover:bg-[var(--color-accent)]/15"
                                            : "text-text-tertiary hover:bg-[var(--color-accent)]/10 hover:text-text-tertiary dark:hover:bg-[var(--color-accent)]/15 cursor-default",
                                )}
                            >
                                {activeFile.saving ? (
                                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                                ) : activeFile.saveError ? (
                                    <AlertCircle className="h-3.5 w-3.5" />
                                ) : (
                                    <Save className="h-3.5 w-3.5" />
                                )}
                            </button>
                        </Tooltip>
                    )}

                    {/* 收藏 — 文档 tab 专属（工作区文件没有 doc_id）。右侧面板
                        里的文档没有路径栏，这是它们唯一的红心入口。 */}
                    {activeFile?.kind === "doc" && activeFile.docId && (
                        <FavoriteButton
                            docId={activeFile.docId}
                            favorited={activeFile.favorited}
                        />
                    )}
                </div>
            </div>

            {/* Editor area — Editor is mounted whenever there is at least one
                open file. Switching tabs changes `path` (and therefore the
                Monaco model) without recreating the Editor instance, so LSP
                cross-file navigation no longer races with editor remounts.

                No inner border: the outer wrapper's `border border-right-
                panel-border` is the panel's silhouette, and the tab bar's
                own `border-b` is the divider between the tab strip and the
                Monaco surface below. */}
            <div
                className="relative flex flex-1 flex-col overflow-hidden"
                // Preview mode: a right-click anywhere in the rendered file
                // opens the same menu as the tab's own right-click. Viewers
                // that own a richer menu (image point/region, PDF framing)
                // stopPropagation, so theirs still wins.
                // ponytail: a hosted preview (WorkspaceHtmlPreview / visual
                // app) runs in its own webview — its right-clicks never reach
                // this DOM handler. Upgrade path: a native menu in the webview
                // host if that surface ever needs it.
                onContextMenu={
                    activeFile?.mode === "preview"
                        ? (e) => handleTabContextMenu(e, activeFile)
                        : undefined
                }
            >
                {/* ADR-130 §7.3: every open shell tab keeps its terminal
                    mounted, only the focused one visible. Unmounting on tab
                    switch would throw away the scrollback — and the alt-screen
                    a full-screen program (less, vim) is holding — because the
                    xterm instance *is* the terminal state on this side. */}
                {openFiles
                    .filter((f) => f.kind === "shell")
                    .map((file) => (
                        <div
                            key={file.id}
                            className={cn(
                                "min-h-0 flex-1",
                                file.id === activeFileId ? "flex flex-col" : "hidden",
                            )}
                        >
                            <ShellTabPane
                                nodeId={file.shellNodeId ?? ""}
                                nodeName={file.fileName}
                            />
                        </div>
                    ))}
                {activeFile?.kind === "shell" ? null : !activeFile ? (
                    <div className="flex h-full items-center justify-center text-xs text-text-tertiary ">
                        {t("fileEditor.emptyState")}
                    </div>
                ) : activeFile.kind === "url" ? (
                    <UrlPreviewView url={activeFile.url || activeFile.relPath} fileName={activeFile.fileName} sessionKey={activeFile.id} />
                ) : activeFile.kind === "diff" ? (
                    // ADR-078 decision 7 — read-only side-by-side diff of the
                    // original (HEAD) vs. working-tree content. GitDiffKind
                    // "deleted" arrives with empty `modified`, which Monaco
                    // renders as an empty right pane.
                    <>
                        {activeFile.gitDiffKind === "binary" ? (
                            // ADR-078 decision 4/7 — binary diffs degrade to a
                            // placeholder: /git/diff returns kind=binary with no
                            // content, so show an explicit notice rather than two
                            // empty panes.
                            <div className="flex h-full items-center justify-center text-xs text-text-tertiary ">
                                {t("gitStatus.binaryDiff")}
                            </div>
                        ) : (
                            <div className="flex h-full flex-col">
                                {/* Labels the two side-by-side panes. Backend
                                    pins original=HEAD and modified=working-
                                    tree when cached=0, which is what
                                    GitStatusPanel.openDiff always sends
                                    (fetchDiff(..., 0) — see
                                    core/acowork-runtime/src/usecases/
                                    git_query_impl.rs `diff`). grid-cols-2
                                    keeps each label visually under its pane. */}
                                <div className="grid grid-cols-2 border-b border-right-panel-border bg-surface-subtle text-11">
                                    <button
                                        type="button"
                                        onClick={(e) => {
                                            const next = pickerSide === "base" ? null : "base";
                                            setBaseAnchor(next ? (e.currentTarget as HTMLElement) : null);
                                            setPickerSide(next);
                                        }}
                                        aria-label={t("gitStatus.headLabel")}
                                        className={
                                            "flex items-center gap-2 truncate px-3 py-1 text-left transition-colors " +
                                            (pickerSide === "base"
                                                ? "bg-info-surface text-info"
                                                : "text-text-secondary hover:bg-[var(--color-accent)]/10  dark:hover:bg-[var(--color-accent)]/15")
                                        }
                                    >
                                        <span className="font-medium">
                                            {(!activeFile.diffBaseRef || activeFile.diffBaseRef === "HEAD")
                                                ? t("gitStatus.headLabel")
                                                : activeFile.diffBaseRef.slice(0, 7)}
                                        </span>
                                        <span className="truncate text-text-tertiary ">
                                            {sourceRelPath(activeFile)}
                                        </span>
                                        <svg
                                            className="ml-auto h-3 w-3 shrink-0 opacity-60"
                                            viewBox="0 0 12 12"
                                            fill="none"
                                            stroke="currentColor"
                                            strokeWidth="1.5"
                                            aria-hidden
                                        >
                                            <path d="M3 4.5L6 7.5L9 4.5" />
                                        </svg>
                                    </button>
                                    <button
                                        type="button"
                                        onClick={(e) => {
                                            const next = pickerSide === "head" ? null : "head";
                                            setHeadAnchor(next ? (e.currentTarget as HTMLElement) : null);
                                            setPickerSide(next);
                                        }}
                                        aria-label={t("gitStatus.workingTreeLabel")}
                                        className={
                                            "flex items-center justify-end gap-2 truncate px-3 py-1 text-right transition-colors " +
                                            (pickerSide === "head"
                                                ? "bg-info-surface text-info"
                                                : "text-text-secondary hover:bg-[var(--color-accent)]/10  dark:hover:bg-[var(--color-accent)]/15")
                                        }
                                    >
                                        <span className="truncate text-text-tertiary ">
                                            {sourceRelPath(activeFile)}
                                        </span>
                                        <span className="font-medium">
                                            {!activeFile.diffHeadRef
                                                ? t("gitStatus.workingTreeLabel")
                                                : activeFile.diffHeadRef.slice(0, 7)}
                                        </span>
                                        <svg
                                            className="h-3 w-3 shrink-0 opacity-60"
                                            viewBox="0 0 12 12"
                                            fill="none"
                                            stroke="currentColor"
                                            strokeWidth="1.5"
                                            aria-hidden
                                        >
                                            <path d="M3 4.5L6 7.5L9 4.5" />
                                        </svg>
                                    </button>
                                </div>
                                {pickerSide && (
                                    <CommitPicker
                                        anchorEl={pickerSide === "base" ? baseAnchor : headAnchor}
                                        currentRef={
                                            pickerSide === "base"
                                                ? (activeFile.diffBaseRef ?? "HEAD")
                                                : (activeFile.diffHeadRef ?? "")
                                        }
                                        allowWorkingTree={pickerSide === "head"}
                                        agentId={activeFile.agentId}
                                        workspaceId={activeFile.workspaceId}
                                        relPath={sourceRelPath(activeFile)}
                                        onSelect={(ref) => {
                                            if (pickerSide === "base") {
                                                void applyDiffRefs(ref, activeFile.diffHeadRef ?? "");
                                            } else {
                                                void applyDiffRefs(activeFile.diffBaseRef ?? "HEAD", ref);
                                            }
                                            setPickerSide(null);
                                            setBaseAnchor(null);
                                            setHeadAnchor(null);
                                        }}
                                        onClose={() => {
                                            setPickerSide(null);
                                            setBaseAnchor(null);
                                            setHeadAnchor(null);
                                        }}
                                    />
                                )}
                                <div className="min-h-0 flex-1">
                                    <DiffEditor
                                        original={activeFile.originalContent}
                                        modified={activeFile.content}
                                        language={activeFile.language}
                                        theme={resolvedMonacoTheme}
                                        onMount={(ed) => setDiffEditor(ed)}
                                        options={{
                                            minimap: { enabled: false },
                                            fontSize: editorFontSize,
                                            lineNumbers: "on",
                                            scrollBeyondLastLine: false,
                                            readOnly: true,
                                            // Diff mode follows the per-tab toggle
                                            // (OpenFile.diffInlineMode, seeded to
                                            // `true` by openVirtualFile for new diff
                                            // tabs). Inline is the default — single
                                            // pane with +/- colour blocks; flipping
                                            // to false restores the side-by-side
                                            // two-pane layout (ADR-078 decision 7).
                                            renderSideBySide: !activeFile.diffInlineMode,
                                            // ADR-078 decision 7: when side-by-side
                                            // is explicitly chosen, hold the two-
                                            // pane layout at any editor width.
                                            // Monaco otherwise auto-switches to
                                            // inline when the container is narrower
                                            // than renderSideBySideInlineBreakpoint
                                            // (default 900 px). For inline mode
                                            // the option is irrelevant — Monaco is
                                            // already single-pane.
                                            useInlineViewWhenSpaceIsLimited: false,
                                            // Disable Monaco's diff overview ruler. The
                                            // ruler paints a 30-px-wide marker strip on
                                            // the modified (right) pane only — see
                                            // monaco-editor/.../overviewRulerFeature.js
                                            // (ONE_OVERVIEW_WIDTH=15, ENTIRE=15*2=30) —
                                            // which stacks visually on top of the
                                            // 14-px scrollbar there. Result: the right
                                            // scrollbar looks ~2x wider than the left's
                                            // (which has no ruler). Diff markers are
                                            // still conveyed by the per-line green/red
                                            // highlights inside the panes, which is the
                                            // primary affordance.
                                            renderOverviewRuler: false,
                                            automaticLayout: true,
                                            padding: { top: 8 },
                                        }}
                                    />
                                </div>
                            </div>
                        )}
                        {/* Floating Up / Down hunk-jump + (log only)
                            Load-older overlay — sibling of the DiffEditor
                            so its `absolute right-4` anchors to the same
                            `relative` editor-area div. Wired to
                            Monaco's IStandaloneDiffEditor.goToDiff
                            (defined in monaco-editor editor.api.d.ts
                            IDiffEditor) — no custom hunk parsing needed. */}
                        <GitVirtualNav file={activeFile} diffEditor={diffEditor} />
                    </>
                ) : activeFile.kind === "log" ? (
                    // ADR-078 decision 7 — read-only single-pane commit log.
                    <>
                        <Editor
                            path={activeFile.relPath}
                            value={activeFile.content}
                            language={activeFile.language}
                            theme={resolvedMonacoTheme}
                            keepCurrentModel={false}
                            options={{
                                minimap: { enabled: false },
                                fontSize: editorFontSize,
                                lineNumbers: "off",
                                scrollBeyondLastLine: false,
                                readOnly: true,
                                wordWrap: "on",
                                automaticLayout: true,
                                padding: { top: 8 },
                            }}
                        />
                        {/* Floating Up / Down / Load-older overlay — see
                            diff branch comment above. Log tabs pass
                            `diffEditor={null}` because the load-older
                            button doesn't need the Monaco editor. */}
                        <GitVirtualNav file={activeFile} diffEditor={null} />
                    </>
                ) : activeFile.kind === "attachment" ? (
                    // Inbox chat attachment (ADR-076) — the body was fetched
                    // from the chat blob route by the caller and lives only in
                    // this tab. Strictly read-only: it is someone else's sent
                    // file, there is no workspace to write it back to, and
                    // `handleEditorChange` ignores edits for any non-"file"
                    // kind, so leaving the editor editable would silently
                    // swallow typing. Line numbers on and word wrap only for
                    // extensionless plain text (logs, csv) — same look as a
                    // workspace file otherwise.
                    <Editor
                        path={activeFile.relPath}
                        value={activeFile.content}
                        language={activeFile.language}
                        theme={resolvedMonacoTheme}
                        keepCurrentModel={false}
                        options={{
                            minimap: { enabled: false },
                            fontSize: editorFontSize,
                            lineNumbers: "on",
                            scrollBeyondLastLine: false,
                            readOnly: true,
                            wordWrap: activeFile.language === "plaintext" ? "on" : "off",
                            automaticLayout: true,
                            padding: { top: 8 },
                        }}
                    />
                ) : activeFile.kind === "doc" ? (
                    // Online doc-service entry — opened by `openDocEntry`.
                    // Imported files → shared byte viewers. Markdown → Tiptap
                    // edit (default) or DocMarkdownView preview; save goes
                    // through `saveFile` → `PUT /docs/{id}` with base_version.
                    activeFile.loading ? (
                        <div className="flex h-full items-center justify-center gap-2 text-xs text-text-tertiary">
                            <Loader2 className="h-4 w-4 animate-spin" />
                            {t("fileEditor.previewLoading")}
                        </div>
                    ) : activeFile.docEntry && isImportedEntry(activeFile.docEntry) ? (
                        // Stay in this FileEditorPanel tab — same craft /
                        // document / image viewers as workspace files.
                        // DocFilePreview must NOT be used here: its craft
                        // path auto-navs via DocOpenInHostedApp (correct for
                        // the Docs workbench, wrong for the right-rail Docs
                        // source that opens into the chat editor column).
                        <ImportedDocTabPreview
                            entry={activeFile.docEntry}
                            tabId={activeFile.id}
                            previewSeq={activeFile.previewSeq}
                            waitForVisualApp={waitForVisualApp}
                            visualApp={visualApp}
                            loadingLabel={t("fileEditor.previewLoading")}
                            addToChatUnavailable={t("doc.filePreview.addToChatUnavailable")}
                        />
                    ) : (
                        <div className="flex h-full min-h-0 flex-col">
                            {activeFile.saveError?.startsWith("version_conflict") && (
                                <div className="flex shrink-0 items-center gap-2 border-b border-warning-border bg-warning-surface px-3 py-1.5 text-11 text-warning-quiet">
                                    <span className="flex-1">{t("doc.versionConflict")}</span>
                                    <button
                                        type="button"
                                        onClick={() => void refreshDoc(activeFile.id)}
                                        className="inline-flex items-center gap-1 rounded bg-warning-solid px-2 py-0.5 font-medium text-white hover:bg-amber-700"
                                    >
                                        <RefreshCw className="h-3 w-3" aria-hidden />
                                        {t("doc.refreshNow")}
                                    </button>
                                </div>
                            )}
                            {activeFile.saveError && !activeFile.saveError.startsWith("version_conflict") && (
                                <div className="flex shrink-0 items-center gap-2 border-b border-danger-border bg-danger-surface px-3 py-1.5 text-11 text-danger-text">
                                    <AlertCircle className="h-3.5 w-3.5 shrink-0" aria-hidden />
                                    <span className="min-w-0 flex-1 break-all">{activeFile.saveError}</span>
                                </div>
                            )}
                            {activeFile.mode === "preview" ? (
                                <div className="min-h-0 flex-1">
                                    <DocMarkdownView
                                        content={activeFile.content}
                                        basePath={activeFile.docEntry?.path}
                                    />
                                </div>
                            ) : (
                                <div className="min-h-0 min-w-0 flex-1">
                                    {RichEditorComp ? (
                                        <RichEditorComp
                                            key={activeFile.docId ?? activeFile.id}
                                            contentMd={activeFile.content}
                                            readOnly={docHealthy === false}
                                            placeholder={t("doc.richPlaceholder")}
                                            onContentChange={(md) =>
                                                updateContent(activeFile.id, md)
                                            }
                                            onSave={() => void saveFile(activeFile.id)}
                                            onEditorReady={(ed) => {
                                                docEditorRef.current = ed;
                                                const file = useFileEditorStore
                                                    .getState()
                                                    .openFiles.find((f) => f.id === activeFile.id);
                                                if (!file?.cursorLine && !file?.searchMatchText) return;
                                                void import("../doc/docSearchHitFlash").then(
                                                    ({ flashDocSearchHit }) => {
                                                        flashDocSearchHit(ed as never, {
                                                            line: file.cursorLine,
                                                            matchText: file.searchMatchText,
                                                        });
                                                    },
                                                );
                                                useFileEditorStore.setState((state) => ({
                                                    openFiles: state.openFiles.map((f) =>
                                                        f.id === activeFile.id
                                                            ? {
                                                                  ...f,
                                                                  cursorLine: undefined,
                                                                  searchMatchText: undefined,
                                                              }
                                                            : f,
                                                    ),
                                                }));
                                            }}
                                        />
                                    ) : richFailed ? (
                                        <div className="flex h-full items-center justify-center text-xs text-text-tertiary">
                                            {t("doc.richLoadFailed")}
                                        </div>
                                    ) : (
                                        <div className="flex h-full items-center justify-center gap-2 text-xs text-text-tertiary">
                                            <Loader2 className="h-4 w-4 animate-spin" aria-hidden />
                                            {t("doc.editorLoadingRich")}
                                        </div>
                                    )}
                                </div>
                            )}
                        </div>
                    )
                ) : waitForVisualApp ? (
                    <div className="flex h-full items-center justify-center gap-2 text-xs text-text-tertiary">
                        <Loader2 className="h-4 w-4 animate-spin" />
                        {t("fileEditor.previewLoading")}
                    </div>
                ) : visualApp ? (
                    // ADR-121: visual hosted-app artefact. Preview is an
                    // AppFrame in this editor pane — never a chat bubble.
                    // An enabled visual app that declared this extension
                    // takes over the built-in office/PDF viewers. It unmounts
                    // with the tab: a kept-alive frame holds a wasm instance and
                    // its fonts (100 MB+) for no gain once a cold start is cheap.
                    <VisualAppPreview file={activeFile} />
                ) : isDocumentViewerFile(activeFile) ? (
                    // Document preview stack (pdf / xlsx / xls / csv / docx /
                    // pptx / legacy doc·ppt card). These tabs skip the
                    // base64 content load entirely — the viewer fetches the
                    // bytes itself through the blob path, so the chain MUST
                    // intercept before the image / markdown / Monaco branches,
                    // which would otherwise render an empty buffer.
                    <Suspense
                        fallback={
                            <div className="flex h-full items-center justify-center gap-2 text-xs text-text-tertiary">
                                <Loader2 className="h-4 w-4 animate-spin" />
                                {t("fileEditor.previewLoading")}
                            </div>
                        }
                    >
                        {renderDocViewer(activeFile, docChat)}
                    </Suspense>
                ) : activeFile.mode === "preview" && activeFile.mimeType?.startsWith("image/") ? (
                    // Image preview (raster via the blob path, or SVG
                    // re-encoded from its XML text — see `activeImageSrc`).
                    // `ImageViewer` owns the zoom / coordinate / selection
                    // surface; the two chat hand-offs below turn its gestures
                    // into a composer insertion. Both `blob:` and `data:` URLs
                    // are same-origin for the canvas, so the region crop can
                    // read the pixels back.
                    activeImageSrc === null ? (
                        rasterImageBlob.error ? (
                            <div className="flex h-full flex-col items-center justify-center gap-2 text-xs text-text-tertiary">
                                <AlertCircle className="h-4 w-4" />
                                {t("fileEditor.previewLoadFailed")}
                                <button
                                    className="rounded border border-border-default px-2 py-1 hover:bg-[var(--color-accent)]/10"
                                    onClick={rasterImageBlob.retry}
                                >
                                    {t("fileEditor.previewRetry")}
                                </button>
                            </div>
                        ) : (
                            <div className="flex h-full items-center justify-center gap-2 text-xs text-text-tertiary">
                                <Loader2 className="h-4 w-4 animate-spin" />
                                {t("fileEditor.previewLoading")}
                            </div>
                        )
                    ) : (
                        <ImageViewer
                            src={activeImageSrc}
                            fileName={activeFile.fileName}
                            // Double-click back to the source is only offered
                            // for SVG: its source is editable XML. A raster
                            // image's "source" is a base64 blob, and switching
                            // to Monaco to show it is not an edit affordance.
                            onOpenSource={
                                activeFile.mimeType === "image/svg+xml"
                                    ? handleImagePreviewDoubleClick
                                    : undefined
                            }
                            openSourceHint={t("fileEditor.previewDoubleClickHint")}
                            addToChatDisabledTitle={addToChatDisabledTitle}
                            onAddPointToChat={handleImageAddPointToChat}
                            onAddRegionToChat={handleImageAddRegionToChat}
                        />
                    )
                ) : activeFile.mode === "preview" && activeFile.mimeType === "text/html" ? (
                    // ADR-112: served as a real HTTP document through the
                    // address-bar browser — the browser itself resolves CSS /
                    // JS / font sub-resources (a Blob + `<base href>` could not
                    // authenticate them: they 401'd).
                    <WorkspaceHtmlPreview
                        agentId={activeFile.agentId}
                        workspaceId={activeFile.workspaceId}
                        relPath={activeFile.relPath}
                        fileName={activeFile.fileName}
                    />
                ) : activeFile.mode === "preview" ? (
                    <MarkdownPreviewView file={activeFile} />
                ) : monacoReady ? (
                    <>
                        {/* Markdown editing toolbar — only for .md source files;
                            shared with the doc editor (components/markdown). */}
                        {activeFile.language === "markdown" && (
                            <MarkdownToolbar editor={editorRef.current} disabled={activeFile.loading} />
                        )}
                        <div className="min-h-0 flex-1">
                        <Editor
                            path={activeReadyRelPath}
                            value={activeFile && !activeFile.loading ? activeFile.content : undefined}
                            language={activeFile && !activeFile.loading ? activeFile.language : undefined}
                            theme={resolvedMonacoTheme}
                            onChange={handleEditorChange}
                            onMount={handleEditorMount}
                            keepCurrentModel
                            options={{
                                minimap: { enabled: false },
                                fontSize: editorFontSize,
                                lineNumbers: "on",
                                scrollBeyondLastLine: false,
                                wordWrap: "off",
                                tabSize: 2,
                                renderWhitespace: "selection",
                                padding: { top: 8 },
                                automaticLayout: true,
                                readOnly: false,
                            }}
                        />
                        {/* Floating "Add to Chat" button near selection end */}
                        {selectionRange && addToChatPos && (
                            <button
                                onClick={handleAddSelectionToChat}
                                // Kept visible-but-disabled rather than hidden
                                // when the session is read-only: the button
                                // floats next to the user's own selection, so
                                // silently vanishing looks like a bug. The
                                // reason is still discoverable from the
                                // context menu's disabled item.
                                disabled={addToChatDisabledReason !== null}
                                title={addToChatDisabledReason === "read-only-session"
                                    ? t("chatPanel.readOnlySession")
                                    : addToChatDisabledReason === "no-session"
                                        ? t("workspace.search.addToChatDisabled.no-session")
                                        : undefined}
                                className="absolute z-30 flex items-center gap-1.5 rounded-md px-2 py-1 text-xs font-medium text-white shadow-md transition-colors disabled:cursor-not-allowed disabled:opacity-50"
                                style={{
                                    top: addToChatPos.top,
                                    left: addToChatPos.left,
                                    backgroundColor: "var(--color-accent)",
                                    borderColor: "color-mix(in srgb, var(--color-accent) 70%, black)",
                                    borderWidth: 1,
                                    borderStyle: "solid",
                                }}
                                onMouseEnter={(e) => { e.currentTarget.style.filter = "brightness(0.88)"; }}
                                onMouseLeave={(e) => { e.currentTarget.style.filter = ""; }}
                            >
                                <MessageSquarePlus className="h-3.5 w-3.5" />
                                Add to Chat
                            </button>
                        )}
                        {activeFile.loading && (
                            <div className="absolute inset-0 flex items-center justify-center gap-2 bg-right-panel/80 text-xs text-text-tertiary">
                                <Loader2 className="h-4 w-4 animate-spin" />
                                Loading...
                            </div>
                        )}
                        </div>
                    </>
                ) : monacoFailed ? (
                    <div className="flex h-full items-center justify-center gap-2 text-xs text-text-tertiary">
                        <AlertCircle className="h-4 w-4" />
                        Editor failed to load. Close and reopen the panel to retry.
                    </div>
                ) : (
                    <div className="flex h-full items-center justify-center gap-2 text-xs text-text-tertiary">
                        <Loader2 className="h-4 w-4 animate-spin" />
                        Loading editor...
                    </div>
                )}
            </div>

            {/* File-status footer — language / LSP / cursor for the active
                tab. It used to float in the app-wide bottom status bar; the
                bottom bar is gone, and a strip that belongs to exactly one
                panel belongs INSIDE that panel, where it cannot drift when
                the panel is resized. */}
            <FileStatusFooter
                activeFile={clusterActiveFile}
                lspEnabled={lspEnabled}
                lspLanguage={lspLanguage}
                lspStatus={lspStatus}
                lspStatusMessage={lspStatusMessage}
            />

            {/* ADR-078 decision 6 — GitStatusBar moved to WorkspaceExplorer
                (workspace-panel bottom) per 2026-XX revision. The editor only
                still owns the *virtual diff/log* render branches (DiffEditor /
                readonly single-pane Monaco) which read `OpenFile.virtual` and
                are independent of gitStore. */}

            {/* Close confirmation dialog */}
            {closingFileId && (
                <div
                    className="fixed inset-0 z-[60] flex items-center justify-center bg-modal-overlay"
                    onClick={() => setClosingFileId(null)}
                >
                    <div
                        className={cn(DIALOG_FRAME_CLASS, "mx-4 w-full max-w-sm p-5")}
                        onClick={(e) => e.stopPropagation()}
                    >
                        <div className="flex items-start gap-3">
                            <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-full bg-warning-surface-hover">
                                <FileText className="h-5 w-5 text-warning" />
                            </div>
                            <div className="flex-1">
                                <h3 className="text-sm font-medium text-text ">
                                    {t("fileEditor.unsavedChanges")}
                                </h3>
                                <p className="mt-1 text-xs text-text-tertiary ">
                                    {t("fileEditor.saveChanges")}
                                </p>
                            </div>
                        </div>
                        <div className="mt-4 flex justify-end gap-2">
                            <button
                                onClick={() => setClosingFileId(null)}
                                className="rounded btn-solid px-3 py-1.5 text-xs"
                            >
                                {t("fileEditor.cancel")}
                            </button>
                            <button
                                onClick={confirmClose}
                                className="rounded btn-accent px-3 py-1.5 text-xs"
                            >
                                {t("fileEditor.discard")}
                            </button>
                        </div>
                    </div>
                </div>
            )}

            {/* Go to File palette (Ctrl+P) */}
            {showGoToFile && activeFile && (
                <GoToFilePalette
                    agentId={activeFile.agentId}
                    workspaceId={activeFile.workspaceId}
                    onClose={() => {
                        setShowGoToFile(false);
                        editorRef.current?.focus();
                    }}
                />
            )}

            {/* Symbol Search panel (Ctrl+T) — Go to Symbol in Workspace (LSP) */}
            {showSymbolSearch && activeFile && (
                <SymbolSearchPanel
                    agentId={activeFile.agentId}
                    workspaceId={activeFile.workspaceId}
                    lspClient={lspClient}
                    workspaceRoot={workspaceRoot}
                    onClose={() => {
                        setShowSymbolSearch(false);
                        editorRef.current?.focus();
                    }}
                />
            )}

            {/* Tab right-click context menu (VSCode-style) — unified component. */}
            <ContextMenu<{ fileId: string }>
                isOpen={tabMenu.isOpen}
                menuProps={tabMenu.menuProps}
                items={tabMenuItems}
                payload={tabMenu.payload}
                selectionAtOpen={tabMenu.selectionAtOpen}
                onClose={tabMenu.close}
            />

            {/* Batch close confirmation (Close Others / Close All with dirty files) */}
            {batchCloseRequest && (
                <div
                    className="fixed inset-0 z-[60] flex items-center justify-center bg-modal-overlay"
                    onClick={() => setBatchCloseRequest(null)}
                >
                    <div
                        className={cn(DIALOG_FRAME_CLASS, "mx-4 w-full max-w-sm p-5")}
                        onClick={(e) => e.stopPropagation()}
                    >
                        <div className="flex items-start gap-3">
                            <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-full bg-warning-surface-hover">
                                <FileText className="h-5 w-5 text-warning" />
                            </div>
                            <div className="flex-1">
                                <h3 className="text-sm font-medium text-text ">
                                    {t("fileEditor.unsavedChanges")}
                                </h3>
                                <p className="mt-1 text-xs text-text-tertiary ">
                                    {batchCloseRequest.kind === "all"
                                        ? t("fileEditor.batchCloseAllConfirm", {
                                            count: batchCloseRequest.dirtyCount,
                                        })
                                        : t("fileEditor.batchCloseOthersConfirm", {
                                            count: batchCloseRequest.dirtyCount,
                                        })}
                                </p>
                            </div>
                        </div>
                        <div className="mt-4 flex justify-end gap-2">
                            <button
                                onClick={() => setBatchCloseRequest(null)}
                                className="rounded btn-solid px-3 py-1.5 text-xs"
                            >
                                {t("fileEditor.cancel")}
                            </button>
                            <button
                                onClick={confirmBatchClose}
                                className="rounded btn-accent px-3 py-1.5 text-xs"
                            >
                                {t("fileEditor.discard")}
                            </button>
                        </div>
                    </div>
                </div>
            )}
        </div>
    );
}
