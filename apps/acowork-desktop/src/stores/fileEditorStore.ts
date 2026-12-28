import { create } from "zustand";
import { useSettingsStore } from "./settingsStore";
import { useAuthStore } from "./authStore";
import { DEFAULT_GATEWAY_URL } from "../lib/config";
import { invalidateWorkspaceFileBlob } from "../lib/workspaceFileBlob";
import { HOSTED_PREVIEW_EXT_RE } from "../components/editor/filePreview";
import { log } from "../lib/logger";
import { withSetupTargetQuery } from "../lib/setupTarget";
import { DocApiError, getDoc, updateDoc } from "../lib/doc-api";
import { invalidateDocFileBlob } from "../lib/docFileBlob";
import {
    docEntryFileName,
    docEntryFromRead,
    isImportedEntry,
    type DocEntryRef,
} from "../lib/docEntry";
import type { DocRead } from "../lib/doc-types";
import type { GitCommitDto } from "./gitStore";

/**
 * Check if a string looks like a valid HTTP/HTTPS URL.
 * Returns the normalized URL (lowercased scheme) or null if not a valid http(s) URL.
 */
function normalizeUrl(candidate: string): string | null {
    if (!candidate) return null;
    const trimmed = candidate.trim();
    try {
        const url = new URL(trimmed);
        if (url.protocol === "http:" || url.protocol === "https:") {
            return url.href;
        }
        return null;
    } catch {
        return null;
    }
}

// ── Dispose registry ─────────────────────────────────────────────────────────
//
// FileEditorPanel owns the Monaco TextModel for each opened file (plus its
// LSP didClose side-effect). When any caller closes a file — UI X button,
// right-click menu, batch-confirm dialog, panel unmount, or an external
// trigger like workspaceFsEvents reacting to a disk-delete — the store
// must release the Monaco TextModel. But the store has no Monaco reference,
// and pushing Monaco knowledge down into the store would couple the data
// layer to the editor implementation.
//
// This module-level registry inverts the dependency: the owning component
// registers a disposer on mount, the close actions invoke every registered
// disposer for each removed file, and the store stays free of editor
// internals. New close paths (e.g. the disk-delete watcher) get correct
// disposal for free — no caller can forget to release.
//
// The registry is a Set rather than a single function because the panel
// may legitimately want to register multiple disposers (today only one is
// needed; future renderers — a separate LSP-tracker panel, a search-result
// preview — could each register their own).
type FileDisposer = (file: OpenFile) => void;
const fileDisposers = new Set<FileDisposer>();

/**
 * Register a disposer invoked once per file removed by closeFile,
 * closeOthers, or closeAllFiles. Returns an unregister callback for
 * use as the cleanup of a useEffect. Disposers run BEFORE the store
 * mutation, so a disposer that throws still leaves the store consistent
 * for the next call.
 */
export function registerFileDisposer(disposer: FileDisposer): () => void {
    fileDisposers.add(disposer);
    return () => {
        fileDisposers.delete(disposer);
    };
}

/** Invoke every registered disposer for each file in files. */
function disposeFiles(files: OpenFile[]): void {
    for (const file of files) {
        for (const disposer of fileDisposers) {
            try {
                disposer(file);
            } catch (err) {
                log.error("[FileEditorStore] file disposer threw:", err);
            }
        }
    }
}

/** Extension → Monaco language ID mapping */
const EXT_LANGUAGE_MAP: Record<string, string> = {
    rs: "rust",
    ts: "typescript",
    tsx: "typescript",
    js: "javascript",
    jsx: "javascript",
    json: "json",
    // Monaco ships no built-in TOML grammar; TOML syntax is close enough to
    // INI (comments, [sections], key = value) that we reuse "ini" for
    // highlighting. Must stay in lockstep with AgentSetupTab's
    // "TOML is mapped to ini language" when it opens shell_risk_rules.toml.
    toml: "ini",
    yaml: "yaml",
    yml: "yaml",
    md: "markdown",
    html: "html",
    htm: "html",
    css: "css",
    scss: "scss",
    less: "less",
    xml: "xml",
    sh: "shell",
    bash: "shell",
    zsh: "shell",
    ps1: "powershell",
    psm1: "powershell",
    psd1: "powershell",
    bat: "bat",
    cmd: "bat",
    py: "python",
    rb: "ruby",
    go: "go",
    java: "java",
    c: "c",
    h: "c",
    cpp: "cpp",
    cc: "cpp",
    cxx: "cpp",
    hpp: "cpp",
    cs: "csharp",
    swift: "swift",
    kt: "kotlin",
    kts: "kotlin",
    sql: "sql",
    graphql: "graphql",
    gql: "graphql",
    dockerfile: "dockerfile",
    ini: "ini",
    cfg: "ini",
    conf: "ini",
};

/** A file opened in the editor */
export interface OpenFile {
    /** Unique ID: `${agentId}:${workspaceId}:${relPath}` for files, `${agentId}:url:${url}` for URLs */
    id: string;
    agentId: string;
    workspaceId: string;
    /**
     * ADR-135 D15/D18: when this tab was opened from Setup targeting a child
     * definition (`?subagent=`), keep the name so read/save/refresh hit the
     * child package_dir rather than the primary package root.
     */
    setupTarget?: string | null;
    relPath: string;
    fileName: string;
    /** Current content (may differ from originalContent when dirty) */
    content: string;
    /** Original content loaded from disk */
    originalContent: string;
    loading: boolean;
    saving: boolean;
    /** Monaco language ID (e.g. "typescript", "rust") */
    language: string;
    /** Whether the file has unsaved changes */
    dirty: boolean;
    /** Set when the last save attempt failed. Cleared on next successful save or on content edit. */
    saveError?: string;
    /** If set, editor should reveal this line (1-based) after mount */
    cursorLine?: number;
    /** Optional verbatim match text for TipTap doc search flash. */
    searchMatchText?: string;
    /** "edit" = Monaco editor; "preview" = read-only Markdown render. */
    mode: "edit" | "preview";
    /** "file" = workspace file; "url" = external URL loaded in an iframe;
     *  "diff" / "log" = read-only virtual files from the Git Status Bar
     *  (ADR-078 decision 7) — never saved, never dirty, no fs-watch;
     *  "attachment" = read-only virtual preview of an inbox chat attachment
     *  (ADR-076 blob owned by the Gateway, not a workspace file) — also
     *  never saved, never dirty, no fs-watch;
     *  "doc" = a doc-service online document, fetched by `doc_id` through the
     *  Gateway doc proxy (not a workspace file). Markdown bodies are editable
     *  (Tiptap) and save via `PUT /docs/{id}` with optimistic concurrency;
     *  imported entries (pdf/office/…) stay preview-only. No workspace
     *  fs-watch — freshness is tab Refresh / reopen;
     *  "shell" = an interactive PTY session on a device node (ADR-130 §7.3).
     *  Like the other virtual kinds it has no workspace, no disk and no save
     *  path, and every `kind === "file"` gate in the panel skips it — the
     *  pane is a terminal, not an editor. */
    kind: "file" | "url" | "diff" | "log" | "attachment" | "doc" | "shell";
    /** The doc-service document id (only for kind === "doc"). Stable across
     *  rename/move, so it — not the path — keys the tab. */
    docId?: string;
    /** The entry itself (only for kind === "doc") — path / name / ext in the
     *  one shared shape (`lib/docEntry.ts`). Keeping the whole ref on the tab
     *  means the viewer branch neither re-derives the file name nor guesses
     *  whether the entry has editable Markdown body. */
    docEntry?: DocEntryRef;
    /** Document version last loaded (only for kind === "doc"). */
    docVersion?: number;
    /** 是否已被当前调用者收藏（`kind === "doc"`）：来自 `GET /docs/{id}` 的
     *  per-caller 投影，跟着 `docReadPatch` 一起进 tab（红心要能画在工具条上）。 */
    favorited?: boolean;
    /** The device node this terminal is attached to (only for kind ===
     *  "shell"). The tab id is `shell:${nodeId}`, so one node has at most one
     *  shell tab — the same singleton rule the node's own 4-session ceiling
     *  implies for a single Desktop. */
    shellNodeId?: string;
    /** The URL to load (only for kind === "url") */
    url?: string;
    /** ADR-078: git diff classification for kind === "diff" virtual
     *  tabs ("modified" | "untracked" | "deleted" | "binary" | "nochange"). */
    gitDiffKind?: string;
    /** ADR-078 extension: base revision for the diff (default "HEAD").
     *  Set when the user picks a different base via the diff banner. */
    diffBaseRef?: string;
    /** ADR-078 extension: compare revision for the diff.
     *  "" (default) means the working tree; any git ref is accepted.
     *  Set when the user picks a different compare via the diff banner. */
    diffHeadRef?: string;
    /** ADR-078 diff-mode toggle: when true (default for new diff
     *  tabs — seeded by openVirtualFile), render the virtual diff tab
     *  in Monaco's INLINE form (one pane, +/- colour-coded blocks).
     *  When false, the side-by-side two-pane layout is used.
     *  User flips via the GitVirtualNav toggle; persists with the tab
     *  until closed. Inline is the default because single-file +/- diff
     *  is denser on narrow editor widths and matches the "what
     *  changed here" reading the user does in 90% of cases. */
    diffInlineMode?: boolean;
    /** Pagination state for kind === "log" virtual tabs.
     *
     *  - `loadedCommits` is the cache of every commit we've fetched for
     *    this tab so far (newest first). It only GROWS — backward
     *    navigation never trims it, so the user can flip forward again
     *    without a network round-trip. Capped at LOG_MAX_LIMIT (200,
     *    matches Runtime's `core/.../git_query_impl.rs` LOG_MAX_LIMIT).
     *  - `displayedLimit` is the size of the window currently visible
     *    (= commits.slice(0, displayedLimit).length). Ranged between
     *    LOG_STEP (50, the initial page) and LOG_MAX_LIMIT (200).
     *
     *  Both fields are read by GitVirtualNav's Prev / Next page buttons. */
    loadedCommits?: GitCommitDto[];
    /** See `loadedCommits` — current display window size. */
    displayedLimit?: number;
    /** Set true once a `fetchLog` call returned fewer commits than
     *  asked for — i.e. we've reached the end of the file's history
     *  and another "Next" click would just return the same tail. The
     *  Next button in GitVirtualNav reads this and disables itself;
     *  the cache (`loadedCommits`) is preserved so Prev still works.
     *  Cleared by closeFile / workspace switch (handled by the file
     *  being replaced wholesale). */
    reachedEnd?: boolean;
    /** MIME type from Gateway response (e.g. "image/png", "text/html").
     *  For document-preview files (pdf/office) it is inferred client-side
     *  from the extension — those tabs never fetch the JSON content. */
    mimeType?: string;
    /** Bumped by `refreshFile` for document-preview files when an fs event
     *  invalidated the cached bytes — viewers add it to their fetch effect
     *  deps so the tab re-reads the file without a content round-trip. */
    previewSeq?: number;
    // ── ADR-058: external-modification conflict tracking ──
    /** Disk mtime (RFC3339 string) as of the last read/save — used to
     *  distinguish real external writes from touch/chmod noise. */
    diskModified?: string;
    /** Disk size (bytes) as of the last read/save — pairs with diskModified. */
    diskSize?: number;
    /** Save-success moment (Desktop local clock, epoch ms). Used to
     *  suppress the echo of our own write coming back via MQTT. */
    lastSavedAtMs?: number;
    /** Set when the file was deleted on disk while the tab is dirty. */
    diskDeleted?: boolean;
    /** External-change conflict state ("modified" | "deleted"). */
    diskConflict?: "modified" | "deleted";
}

interface FileEditorState {
    openFiles: OpenFile[];
    activeFileId: string | null;

    /** Open a file in edit mode (or activate if already open). Fetches content from Gateway.
     * @param line - Optional 1-based line number to reveal after opening
     * @param setupTarget - ADR-135 Setup child name; appends `?subagent=` on file URLs */
    openFile: (
        agentId: string,
        workspaceId: string,
        relPath: string,
        line?: number,
        setupTarget?: string | null,
    ) => Promise<void>;
    /** Open a file in read-only preview mode. Re-fetches content from disk.
     *  - If the file is already open in preview mode, just activates it.
     *  - If the file is open in edit mode, switches that tab to preview mode. */
    openPreview: (agentId: string, workspaceId: string, relPath: string) => Promise<void>;
    /** Open a file with pre-loaded content (skips Gateway fetch). Used by LSP cross-file navigation. */
    openFileWithContent: (agentId: string, workspaceId: string, relPath: string, content: string, language: string) => void;
    /** Open a group's `chat.md` (the editable body only — the non-trimmable
     *  `# Safety` tail is not shown, the server re-appends it on save) as a
     *  Monaco tab. The session id scopes the tab; Save routes back through the
     *  chat-prompt endpoint (`saveFile` detects the sentinel workspace). */
    openGroupChatMd: (sessionId: string, content: string) => void;
    /** Open a read-only virtual tab for an inbox chat attachment (ADR-076).
     *  Content is supplied by the caller (already fetched from the chat
     *  blob route) — no workspace, no Gateway file fetch, never dirty,
     *  never saved. Tabs are addressed as
     *  `attachment:${chatId}:${attachmentId}`, so opening the same
     *  attachment again activates the existing tab instead of stacking
     *  duplicates. Keyed on the chat, not the account: the group surface
     *  never holds an owning `userId`, and a chat id is already unique. */
    openAttachmentPreview: (opts: {
        chatId: string;
        attachmentId: string;
        fileName: string;
        content: string;
        language: string;
    }) => void;
    /** Open a doc-service entry as a read-only virtual tab. **The one entry
     *  point** for a document reference from outside the doc panel — chat
     *  deliverable cards, Markdown links, PM refs and search hits all call it.
     *
     *  Which view the tab gets is decided here, once, by
     *  `lib/docEntry.ts::docEntryKind()`:
     *    - `"markdown"` → body fetched by `doc_id` through the Gateway doc
     *      proxy and rendered read-only;
     *    - `"file"` (pdf / docx / xlsx / pptx / image) → the tab hosts the same
     *      byte viewer the doc panel and the workspace use (`DocFilePreview`),
     *      bytes come from the blob cache, nothing is fetched into `content`.
     *
     *  Addressed as `doc:${docId}` (stable across rename/move); reopening
     *  activates the existing tab. Never saved, never dirty, no fs-watch. */
    /** ADR-130 §7.3: show this node's shell as a tab in the editor pane.
     *  Idempotent — an already-open shell tab is focused, not duplicated.
     *  Starting/stopping the PTY is *not* this store's job: `lib/shellTabs.ts`
     *  owns that binding, so the tab model stays free of session semantics. */
    openShellTab: (nodeId: string, nodeName: string) => void;
    openDocEntry: (
        entry: DocEntryRef,
        opts?: { line?: number; matchText?: string },
    ) => void;
    /** Open a URL in a new tab (rendered in an iframe). Does nothing if the URL is invalid. */
    openUrl: (agentId: string, url: string) => void;
    /** ADR-078: open a read-only virtual diff/log tab (Monaco DiffEditor
     *  or plaintext). Content is supplied directly — no Gateway fetch,
     *  no disk, never dirty. Tabs are addressed as
     *  `git:${agentId}:${workspaceId}:${kind}:${relPath}` so switching
     *  agent/workspace never collides with a real file tab. */
    openVirtualFile: (opts: {
        agentId: string;
        workspaceId: string;
        kind: "diff" | "log";
        relPath: string;
        content: string;
        original?: string;
        gitDiffKind?: string;
        language: string;
        /** ADR-XXX: log pagination seed (kind === "log" only). Sets
         *  the initial commit cache + displayed window so GitVirtualNav
         *  can navigate Prev / Next without an extra fetch on first
         *  open. Pass the array returned by the same fetchLog call
         *  that produced `content`, plus the limit used. `reachedEnd`
         *  is seeded true when the initial fetch returned fewer
         *  commits than the limit (small history). */
        loadedCommits?: GitCommitDto[];
        displayedLimit?: number;
        reachedEnd?: boolean;
        /** ADR-XXX: diff ref override — when set, the diff tab will
         *  render against these revisions instead of HEAD vs working
         *  tree. Set by the diff banner commit picker. */
        diffBaseRef?: string;
        diffHeadRef?: string;
    }) => void;
    /** Close a file tab. Returns false if dirty (caller should confirm first). */
    closeFile: (fileId: string, force?: boolean) => boolean;
    /**
     * Force-close every `kind === "doc"` tab whose `docId` is in `docIds`.
     * Used when the doc tree deletes a document / cascades a directory so a
     * Chat-side FileEditorPanel tab cannot Save into a deleted id.
     */
    closeDocTabs: (docIds: readonly string[]) => void;
    /**
     * Patch display metadata on an open doc tab after a tree rename
     * (`name` / path / version). No-op when the tab is not open.
     */
    patchDocTabMeta: (
        docId: string,
        patch: { name: string; path?: string; version?: number },
    ) => void;
    /** 文档 tab 的红心（`kind === "doc"`）——收藏 / 取消后在原地翻，不重开
     *  那个 tab（重开会把没保存的正文丢掉）。右侧面板的文档没有路径栏，
     *  这颗心是它唯一的状态显示。 */
    setDocTabFavorited: (docId: string, favorited: boolean) => void;
    /** Close all tabs except the one with `keepFileId`.
     *  Returns `false` if any non-kept file is dirty and `force` is not set. */
    closeOthers: (keepFileId: string, force?: boolean) => boolean;
    /** Set the active (focused) file */
    setActiveFile: (fileId: string) => void;
    /** Update file content (marks as dirty) */
    updateContent: (fileId: string, content: string) => void;
    /** Replace the content of a virtual (kind === "diff" | "log") tab
     *  WITHOUT flipping the `dirty` flag. Virtual tabs are never saved,
     *  so dirty is meaningless there — using `updateContent` would
     *  spuriously mark them dirty and trigger a stray save-conflict
     *  badge. Used by GitVirtualNav's Prev / Next commit pagination
     *  buttons on log tabs to swap the displayed window in/out. */
    setVirtualFileContent: (
        fileId: string,
        content: string,
        extras?: {
            loadedCommits?: GitCommitDto[];
            displayedLimit?: number;
            reachedEnd?: boolean;
        },
    ) => void;
    /** ADR-078 extension: change the diff base / head refs in place
     *  (no new tab). The actual content re-fetch is the caller's job
     *  — this only updates which refs the tab is bound to so the
     *  banner labels render correctly and a later commit-picker
     *  selection knows what to highlight. */
    updateDiffRefs: (fileId: string, baseRef?: string, headRef?: string) => void;
    /** Flip a diff tab between side-by-side (default) and inline
     *  (single-pane +/- colour blocks). No-op for non-diff tabs. */
    setDiffInlineMode: (fileId: string, inline: boolean) => void;
    /** Save file content to Gateway (workspace file) or doc service (kind doc). */
    saveFile: (fileId: string) => Promise<void>;
    /** Flip edit ↔ preview on an open tab without refetching (doc markdown tabs). */
    setOpenFileMode: (fileId: string, mode: "edit" | "preview") => void;
    /** A hosted app wrote this tab's bytes (ADR-121 §6.4). Stamps the same
     *  `lastSavedAtMs` echo window a text save does: without it the fs event
     *  the write bounces back is read as an external change, the viewer
     *  re-fetches the blob, and the app — handed the document again — reloads
     *  it in front of the user. */
    noteHostedAppSave: (fileId: string) => void;
    /** Re-fetch file content from disk and replace both content and originalContent.
     *  Resets dirty=false. URL-preview tabs (kind === "url") are skipped.
     *  No-op while a refresh is already in flight for this file.
     *  `opts.skipIfDirty` (ADR-058 review M-3): skip instead of overwrite
     *  when the tab turned dirty while the fetch was in flight — used by
     *  fs-event-triggered silent reloads so user input is never clobbered. */
    refreshFile: (fileId: string, opts?: { skipIfDirty?: boolean }) => Promise<void>;
    /** Re-read a doc-service preview tab (kind === "doc") from the doc
     *  service. Markdown bodies go through `getDoc` again; imported entries
     *  (pdf / docx / xlsx / pptx / image) have no Markdown read — their bytes
     *  live in the blob LRU, so the refresh drops the cached entry and bumps
     *  `previewSeq`, which the pane keys the byte viewer on (remount → fresh
     *  fetch through the doc route). No-op while a load is already in flight. */
    refreshDoc: (fileId: string) => Promise<void>;
    /** ADR-058: clear the external-change conflict markers on a tab
     *  (the "Keep mine" answer to a disk-change toast). Purely local —
     *  the disk state itself is untouched. */
    clearDiskConflict: (fileId: string) => void;
    /** Close all open files. If `force` is false and any file is dirty,
     *  no files are closed and the function returns `false`. */
    closeAllFiles: (force?: boolean) => boolean;
    /** Close every tab WITHOUT unsaved changes and return how many closed.
     *  Dirty tabs are never touched — discarding unsaved edits is always a
     *  human decision. Used by surfaces that fold the file pane away as a
     *  whole (the chat card grid) and need the policy "close what is safe
     *  to close" without re-encoding the dirty rule outside this store. */
    closeCleanFiles: () => number;
}

function getGatewayUrl(): string {
    return useSettingsStore.getState().gatewayUrl || DEFAULT_GATEWAY_URL;
}

/**
 * Build the Gateway endpoint URL for a workspace file (read/write).
 * Centralised so all callers (openFile, openPreview, saveFile, refreshFile)
 * stay in sync on workspace_id handling and the `path` query param.
 */
function buildFileUrl(
    agentId: string,
    workspaceId: string,
    relPath: string,
    setupTarget?: string | null,
): string {
    const baseUrl = getGatewayUrl();
    const params = new URLSearchParams();
    if (workspaceId && workspaceId !== "__agent_home__") {
        params.set("workspace_id", workspaceId);
    }
    params.set("path", relPath);
    return withSetupTargetQuery(
        `${baseUrl}/api/agents/${agentId}/workspaces/file?${params.toString()}`,
        setupTarget,
    );
}

/** Tab id for a workspace file; Setup child targets stay distinct from primary. */
function workspaceFileId(
    agentId: string,
    workspaceId: string,
    relPath: string,
    setupTarget?: string | null,
): string {
    if (setupTarget) {
        return `${agentId}:${workspaceId}::sub:${setupTarget}:${relPath}`;
    }
    return `${agentId}:${workspaceId}:${relPath}`;
}

/**
 * The shell risk rules file lives at `<work_dir>/config/shell_risk_rules.toml`,
 * which is NOT inside any workspace — so the generic workspace file API
 * (`/workspaces/file`) cannot write to it. The Runtime exposes a dedicated
 * endpoint `/agents/{id}/shell-risk-rules` that handles persistence and
 * live-reload of the in-memory rule cache.
 *
 * Detect this special file by its path so saveFile routes to the right URL.
 */
const SHELL_RISK_RULES_PATH = "config/shell_risk_rules.toml";
function isShellRiskRulesFile(workspaceId: string, relPath: string): boolean {
    return workspaceId === "__agent_home__" && relPath === SHELL_RISK_RULES_PATH;
}
function buildShellRiskRulesUrl(agentId: string): string {
    return `${getGatewayUrl()}/api/agents/${agentId}/shell-risk-rules`;
}

/**
 * A group's `chat.md` is a second non-workspace Monaco-editable file, opened
 * by the group settings panel via `openFileWithContent` under a sentinel
 * workspace with the session id encoded in the relPath
 * (`chat-sessions/{sessionId}/chat.md`). Like the shell risk rules it is NOT
 * under any workspace, so the generic `/workspaces/file` endpoint can neither
 * read nor write it — the chat-prompt route owns it instead:
 * `/api/chat-sessions/{sessionId}/chat-md`.
 *
 * Two differences from the workspace save path, both handled in `saveFile`:
 *   - the user-service route authenticates from the bearer token the Gateway
 *     forwards, so the save MUST attach `Authorization` (workspace saves do
 *     not — they ride the Gateway's localhost-trusted agent surface);
 *   - the stored body always carries the non-trimmable `# Safety` tail the
 *     server re-appends, but the GET/PUT response hides it, so the tab holds
 *     the editable body only and saving it is round-trip stable.
 */
const GROUP_CHAT_MD_WORKSPACE = "__chat_group__";
const GROUP_CHAT_MD_PREFIX = "chat-sessions/";
function isGroupChatMd(workspaceId: string): boolean {
    return workspaceId === GROUP_CHAT_MD_WORKSPACE;
}
/** Extract the `{sessionId}` from a `chat-sessions/{sessionId}/chat.md` path. */
function groupChatMdSessionId(relPath: string): string | null {
    if (!relPath.startsWith(GROUP_CHAT_MD_PREFIX)) return null;
    const rest = relPath.slice(GROUP_CHAT_MD_PREFIX.length);
    const slash = rest.indexOf("/");
    return slash > 0 ? rest.slice(0, slash) : null;
}
function buildGroupChatMdUrl(sessionId: string): string {
    return `${getGatewayUrl()}/api/chat-sessions/${encodeURIComponent(sessionId)}/chat-md`;
}

function detectLanguage(fileName: string): string {
    const ext = fileName.split(".").pop()?.toLowerCase() || "";
    // Handle special filenames without extension
    const baseName = fileName.toLowerCase();
    if (baseName === "dockerfile") return "dockerfile";
    if (baseName === "makefile") return "makefile";
    if (baseName === ".gitignore" || baseName === ".editorconfig") return "ini";
    return EXT_LANGUAGE_MAP[ext] || "plaintext";
}

// ── Document-preview files (remote file preview plan) ─────────────────
// pdf / office / craft documents open in dedicated viewer components (or a
// hosted app's iframe) that fetch the raw bytes themselves through the
// Gateway raw-file route (see `lib/workspaceFileBlob.ts`). Loading their
// content as base64 through the JSON `/workspaces/file` endpoint would
// transfer megabytes the editor never renders, so these tabs carry an
// EMPTY `content` and a client-side inferred `mimeType`; the viewer keys
// off the MIME to pick the renderer. CSV and the image formats with a
// built-in viewer deliberately stay on their read path (see
// `HOSTED_PREVIEW_EXT_RE`).

/** Whether this file is rendered by a document viewer instead of Monaco. */
export function isDocPreviewFile(fileName: string): boolean {
    return HOSTED_PREVIEW_EXT_RE.test(fileName);
}

/** Client-side MIME inference for document-preview files — the JSON
 *  endpoint they used to go through is never called for them. Keep in
 *  sync with the Runtime's `mime_type_for` (workspace_query_impl.rs). */
const DOC_MIME_MAP: Record<string, string> = {
    pdf: "application/pdf",
    docx: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    xlsx: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    pptx: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    doc: "application/msword",
    xls: "application/vnd.ms-excel",
    ppt: "application/vnd.ms-powerpoint",
    figcraft: "application/x-figcraft",
    deckcraft: "application/x-deckcraft",
    vectorcraft: "application/x-vectorcraft",
    drawcraft: "application/x-vectorcraft",
    vctemplate: "application/x-vectorcraft-template",
    scjson: "application/json",
};

function inferDocMimeType(fileName: string): string {
    const ext = fileName.split(".").pop()?.toLowerCase() || "";
    return DOC_MIME_MAP[ext] ?? "application/octet-stream";
}

/**
 * The OpenFile fields a fresh doc-service read owns: body, baseline, entry
 * metadata and the display path/name. Shared by `openDocEntry`'s first load
 * and `refreshDoc`'s re-read so the two paths can never drift.
 */
function docReadPatch(read: DocRead): Partial<OpenFile> {
    const entry = docEntryFromRead(read);
    return {
        content: read.content,
        originalContent: read.content,
        loading: false,
        docEntry: entry,
        docVersion: read.meta.version,
        favorited: read.favorited,
        relPath: `doc:${read.path}`,
        fileName: docEntryFileName(entry),
    };
}

export const useFileEditorStore = create<FileEditorState>((set, get) => ({
    openFiles: [],
    activeFileId: null,

    openFile: async (
        agentId: string,
        workspaceId: string,
        relPath: string,
        line?: number,
        setupTarget?: string | null,
    ) => {
        const fileId = workspaceFileId(agentId, workspaceId, relPath, setupTarget);
        const existing = get().openFiles.find((f) => f.id === fileId);
        if (existing) {
            // Already open — activate, switch to edit mode if it was preview,
            // and jump to line if specified
            set({
                activeFileId: fileId,
                openFiles: get().openFiles.map((f) =>
                    f.id === fileId
                        ? {
                            ...f,
                            mode: "edit",
                            ...(line !== undefined ? { cursorLine: line } : {}),
                        }
                        : f,
                ),
            });
            return;
        }

        const fileName = relPath.split("/").pop() || relPath;
        const language = detectLanguage(fileName);

        // A fresh tab is a fresh read: the blob LRU is path-keyed and only
        // `refreshFile` invalidates it — after a close + on-disk edit (agent
        // write, external editor) nothing ever does, so the preview would
        // serve the old bytes forever. The already-open branch above returns
        // early, so tab switching keeps its cache hit.
        invalidateWorkspaceFileBlob(agentId, workspaceId, relPath);

        // Add placeholder file
        const newFile: OpenFile = {
            id: fileId,
            agentId,
            workspaceId,
            ...(setupTarget ? { setupTarget } : {}),
            relPath,
            fileName,
            content: "",
            originalContent: "",
            loading: true,
            saving: false,
            language,
            dirty: false,
            mode: "edit",
            ...(line !== undefined ? { cursorLine: line } : {}),
            kind: "file",
        };

        set((state) => ({
            openFiles: [...state.openFiles, newFile],
            activeFileId: fileId,
        }));

        // Document-preview files never go through the base64 JSON read —
        // the viewer fetches raw bytes on demand (see DOC_PREVIEW_EXT_RE
        // above). Mark the tab ready immediately with an inferred MIME.
        if (isDocPreviewFile(fileName)) {
            set((state) => ({
                openFiles: state.openFiles.map((f) =>
                    f.id === fileId
                        ? {
                            ...f,
                            loading: false,
                            mimeType: inferDocMimeType(fileName),
                        }
                        : f,
                ),
            }));
            return;
        }

        // Fetch content from Gateway
        try {
            const url = buildFileUrl(agentId, workspaceId, relPath, setupTarget);
            const resp = await fetch(url);
            if (!resp.ok) {
                log.error("[FileEditorStore] read_file failed:", resp.status);
                // Remove the file on error
                set((state) => ({
                    openFiles: state.openFiles.filter((f) => f.id !== fileId),
                    activeFileId: state.activeFileId === fileId ? null : state.activeFileId,
                }));
                return;
            }
            const data = (await resp.json()) as { content: string; size: number; mimeType: string; modified?: string };
            set((state) => ({
                openFiles: state.openFiles.map((f) =>
                    f.id === fileId
                        ? { ...f, content: data.content, originalContent: data.content, loading: false, mimeType: data.mimeType,
                            // ADR-058: cache disk metadata for conflict checks
                            diskModified: data.modified, diskSize: data.size }
                        : f,
                ),
            }));
        } catch (e) {
            log.error("[FileEditorStore] openFile error:", e);
            set((state) => ({
                openFiles: state.openFiles.map((f) =>
                    f.id === fileId ? { ...f, loading: false } : f,
                ),
            }));
        }
    },

    openPreview: async (agentId: string, workspaceId: string, relPath: string) => {
        const fileId = `${agentId}:${workspaceId}:${relPath}`;
        const fileName = relPath.split("/").pop() || relPath;

        // If already open — just activate and switch to preview mode
        const existing = get().openFiles.find((f) => f.id === fileId);
        if (existing) {
            set({
                activeFileId: fileId,
                openFiles: get().openFiles.map((f) =>
                    f.id === fileId ? { ...f, mode: "preview" } : f,
                ),
            });
            return;
        }

        // Fresh tab = fresh read; see openFile. Without this a file edited
        // while its tab was closed reopens with the LRU's stale bytes.
        invalidateWorkspaceFileBlob(agentId, workspaceId, relPath);

        // Add a preview-mode placeholder
        const newFile: OpenFile = {
            id: fileId,
            agentId,
            workspaceId,
            relPath,
            fileName,
            content: "",
            originalContent: "",
            loading: true,
            saving: false,
            language: "markdown",
            dirty: false,
            mode: "preview",
            kind: "file",
        };

        set((state) => ({
            openFiles: [...state.openFiles, newFile],
            activeFileId: fileId,
        }));

        // Document-preview files: no base64 round-trip, see openFile.
        if (isDocPreviewFile(fileName)) {
            set((state) => ({
                openFiles: state.openFiles.map((f) =>
                    f.id === fileId
                        ? {
                            ...f,
                            loading: false,
                            mimeType: inferDocMimeType(fileName),
                        }
                        : f,
                ),
            }));
            return;
        }

        // Fetch content from Gateway
        try {
            const url = buildFileUrl(agentId, workspaceId, relPath);
            const resp = await fetch(url);
            if (!resp.ok) {
                log.error("[FileEditorStore] openPreview read failed:", resp.status);
                set((state) => ({
                    openFiles: state.openFiles.filter((f) => f.id !== fileId),
                    activeFileId: state.activeFileId === fileId ? null : state.activeFileId,
                }));
                return;
            }
            const data = (await resp.json()) as { content: string; size: number; mimeType: string; modified?: string };
            set((state) => ({
                openFiles: state.openFiles.map((f) =>
                    f.id === fileId
                        ? { ...f, content: data.content, originalContent: data.content, loading: false, mimeType: data.mimeType,
                            // ADR-058: cache disk metadata for conflict checks
                            diskModified: data.modified, diskSize: data.size }
                        : f,
                ),
            }));
        } catch (e) {
            log.error("[FileEditorStore] openPreview error:", e);
            set((state) => ({
                openFiles: state.openFiles.map((f) =>
                    f.id === fileId ? { ...f, loading: false } : f,
                ),
            }));
        }
    },

    openFileWithContent: (agentId: string, workspaceId: string, relPath: string, content: string, language: string) => {
        const fileId = `${agentId}:${workspaceId}:${relPath}`;
        const existing = get().openFiles.find((f) => f.id === fileId);
        if (existing) {
            // Already open, just activate
            set({ activeFileId: fileId });
            return;
        }

        const fileName = relPath.split("/").pop() || relPath;
        const newFile: OpenFile = {
            id: fileId,
            agentId,
            workspaceId,
            relPath,
            fileName,
            content,
            originalContent: content,
            loading: false, // Already have content, no need to fetch
            saving: false,
            language,
            dirty: false,
            mode: "edit",
            kind: "file",
        };

        set((state) => ({
            openFiles: [...state.openFiles, newFile],
            activeFileId: fileId,
        }));
    },

    openGroupChatMd: (sessionId: string, content: string) => {
        // The agentId slot carries the session id so two groups never share a
        // tab key; the workspace + relPath are what `saveFile` matches on.
        get().openFileWithContent(
            sessionId,
            GROUP_CHAT_MD_WORKSPACE,
            `${GROUP_CHAT_MD_PREFIX}${sessionId}/chat.md`,
            content,
            "markdown",
        );
    },

    openAttachmentPreview: ({ chatId, attachmentId, fileName, content, language }) => {
        const fileId = `attachment:${chatId}:${attachmentId}`;
        if (get().openFiles.some((f) => f.id === fileId)) {
            // Already open, just activate — mirrors openFileWithContent.
            set({ activeFileId: fileId });
            return;
        }

        const newFile: OpenFile = {
            id: fileId,
            // Chat attachments are Gateway-owned blobs (ADR-076), not
            // workspace files: there is no agent, no workspace root and
            // nothing to write back to. Empty ids keep the shape happy and
            // every `kind === "file"` gate in FileEditorPanel (save,
            // refresh, LSP, tab context menu, fs-watch) skips the tab.
            agentId: "",
            workspaceId: "",
            // Same trick as the git virtual tabs: prefix the model path so
            // Monaco can never collide this model with a workspace file's,
            // while the tab title stays the attachment name. The id segment
            // keeps two same-named attachments in different chats distinct.
            relPath: `attachment:${chatId}/${attachmentId}/${fileName}`,
            fileName,
            content,
            originalContent: content,
            loading: false,
            saving: false,
            language,
            dirty: false,
            mode: "edit",
            kind: "attachment",
        };

        set((state) => ({
            openFiles: [...state.openFiles, newFile],
            activeFileId: fileId,
        }));
    },

    openShellTab: (nodeId, nodeName) => {
        const fileId = `shell:${nodeId}`;
        if (get().openFiles.some((f) => f.id === fileId)) {
            set({ activeFileId: fileId });
            return;
        }
        const newFile: OpenFile = {
            id: fileId,
            // A node is not a workspace: no agent, no workspace root, nothing
            // to save. Same shape the attachment/doc virtual tabs use, so every
            // `kind === "file"` gate in the panel skips this tab by itself.
            agentId: "",
            workspaceId: "",
            relPath: `shell:${nodeName}`,
            fileName: nodeName,
            content: "",
            originalContent: "",
            loading: false,
            saving: false,
            language: "shell",
            dirty: false,
            mode: "preview",
            kind: "shell",
            shellNodeId: nodeId,
        };
        set((state) => ({
            openFiles: [...state.openFiles, newFile],
            activeFileId: fileId,
        }));
    },

    openDocEntry: (entry, opts) => {
        const fileId = `doc:${entry.docId}`;
        const jump =
            opts?.line !== undefined || opts?.matchText
                ? {
                      ...(opts.line !== undefined ? { cursorLine: opts.line } : {}),
                      ...(opts.matchText ? { searchMatchText: opts.matchText } : {}),
                  }
                : {};
        const existing = get().openFiles.find((f) => f.id === fileId);
        if (existing) {
            // Parity with workspace openFile: re-activating flips preview → edit
            // for Markdown. Imported entries have no edit mode.
            const imported = isImportedEntry(entry);
            set({
                activeFileId: fileId,
                openFiles: imported
                    ? get().openFiles
                    : get().openFiles.map((f) =>
                          f.id === fileId
                              ? { ...f, mode: "edit" as const, ...jump }
                              : f,
                      ),
            });
            return;
        }
        const fileName = docEntryFileName(entry);
        // 导入条目（pdf/docx/xlsx/pptx/图片）没有可编辑正文：不拉 `content`，
        // 也不挂 loading —— tab 直接交给 `DocFilePreview`，字节由它按扩展名
        // 选 viewer、经 blob 缓存取。只有 Markdown 需要一次 `getDoc`。
        const imported = isImportedEntry(entry);
        const newFile: OpenFile = {
            id: fileId,
            // A doc-service document is Gateway-owned, not a workspace file:
            // no agent, no workspace root, nothing to write back to. Empty ids
            // keep the shape happy and every `kind === "file"` gate in
            // FileEditorPanel (save, refresh, LSP, fs-watch, locate) skips it.
            agentId: "",
            workspaceId: "",
            // Prefix the library path so it can never collide with a workspace
            // file's Monaco model; `sourceRelPath` strips the prefix for display.
            relPath: `doc:${entry.path}`,
            fileName,
            content: "",
            originalContent: "",
            loading: !imported,
            saving: false,
            language: imported ? "plaintext" : "markdown",
            dirty: false,
            // Markdown opens in edit (parity with workspace files); imported
            // entries have no editable body so they stay in preview.
            mode: imported ? "preview" : "edit",
            kind: "doc",
            docId: entry.docId,
            docEntry: entry,
            ...jump,
        };
        set((state) => ({ openFiles: [...state.openFiles, newFile], activeFileId: fileId }));
        if (imported) return;

        // Fetch the body through the doc proxy. The tab already exists (with a
        // spinner) so a slow fetch never blocks the click; failure leaves an
        // actionable error in the tab rather than a blank pane.
        void getDoc(entry.docId)
            .then((read) => {
                set((state) => ({
                    openFiles: state.openFiles.map((f) =>
                        f.id === fileId ? { ...f, ...docReadPatch(read) } : f,
                    ),
                }));
            })
            .catch((e: unknown) => {
                log.warn(`[fileEditor] openDocEntry ${entry.docId} failed:`, e);
                const message = e instanceof Error ? e.message : String(e);
                set((state) => ({
                    openFiles: state.openFiles.map((f) =>
                        f.id === fileId ? { ...f, loading: false, saveError: message } : f,
                    ),
                }));
            });
    },

    openVirtualFile: ({ agentId, workspaceId, kind, relPath, content, original, gitDiffKind, language, loadedCommits, displayedLimit, reachedEnd, diffBaseRef, diffHeadRef }) => {
        const fileId = `git:${agentId}:${workspaceId}:${kind}:${relPath}`;
        const existing = get().openFiles.find((f) => f.id === fileId);
        if (existing) {
            // Already open, just activate
            set({ activeFileId: fileId });
            return;
        }

        const fileName = relPath.split("/").pop() || relPath;
        // Monaco addresses the model by `relPath` — for virtual tabs we prefix
        // it with a URI-safe scheme (`diff:src/foo.ts` parses as scheme "diff")
        // so the model never collides with the real file's model. The human
        // readable prefix lives in the tab title too.
        const monacoRelPath = `${kind}:${relPath}`;
        const newFile: OpenFile = {
            id: fileId,
            agentId,
            workspaceId,
            relPath: monacoRelPath,
            fileName: kind === "diff" ? `diff: ${fileName}` : `log: ${fileName}`,
            content,
            originalContent: original ?? content,
            loading: false,
            saving: false,
            // Pagination seed for log tabs — caller (GitStatusPanel.openLog)
            // passes the exact `commits` array + limit it used to build
            // `content`, so GitVirtualNav's Prev / Next buttons can
            // navigate without a refetch on first open. Subsequent
            // navigations update both fields via setVirtualFileContent.
            loadedCommits: kind === "log" ? loadedCommits : undefined,
            displayedLimit: kind === "log" ? displayedLimit : undefined,
            reachedEnd: kind === "log" ? reachedEnd : undefined,
            language,
            dirty: false,
            mode: "edit",
            kind,
            gitDiffKind,
            diffBaseRef,
            diffHeadRef,
            // Diff tabs open in INLINE mode by default — single-pane +/-
            // colour blocks. User can flip to side-by-side via the
            // GitVirtualNav toggle (which writes back through
            // setDiffInlineMode). Log tabs ignore this field.
            diffInlineMode: kind === "diff" ? true : undefined,
        };

        set((state) => ({
            openFiles: [...state.openFiles, newFile],
            activeFileId: fileId,
        }));
    },

    closeFile: (fileId: string, force?: boolean) => {
        const file = get().openFiles.find((f) => f.id === fileId);
        if (!file) return true;
        if (file.dirty && !force) return false;

        // Release Monaco TextModel + LSP didClose BEFORE mutating store state.
        disposeFiles([file]);

        set((state) => {
            const nextFiles = state.openFiles.filter((f) => f.id !== fileId);
            let nextActive = state.activeFileId;
            if (state.activeFileId === fileId) {
                // Activate adjacent tab or null
                const idx = state.openFiles.findIndex((f) => f.id === fileId);
                nextActive = nextFiles.length > 0
                    ? nextFiles[Math.min(idx, nextFiles.length - 1)].id
                    : null;
            }
            return { openFiles: nextFiles, activeFileId: nextActive };
        });
        return true;
    },

    closeDocTabs: (docIds) => {
        if (docIds.length === 0) return;
        const idSet = new Set(docIds);
        const doomed = get().openFiles.filter(
            (f) => f.kind === "doc" && f.docId && idSet.has(f.docId),
        );
        for (const f of doomed) {
            get().closeFile(f.id, true);
        }
    },

    patchDocTabMeta: (docId, patch) => {
        const fileId = `doc:${docId}`;
        set((state) => ({
            openFiles: state.openFiles.map((f) => {
                if (f.id !== fileId || f.kind !== "doc") return f;
                const nextEntry = f.docEntry
                    ? {
                        ...f.docEntry,
                        name: patch.name,
                        ...(patch.path !== undefined ? { path: patch.path } : {}),
                    }
                    : f.docEntry;
                const fileName = nextEntry
                    ? docEntryFileName(nextEntry)
                    : `${patch.name}.md`;
                return {
                    ...f,
                    fileName,
                    docEntry: nextEntry,
                    ...(patch.path !== undefined ? { relPath: `doc:${patch.path}` } : {}),
                    ...(patch.version !== undefined ? { docVersion: patch.version } : {}),
                };
            }),
        }));
    },

    setDocTabFavorited: (docId, favorited) => {
        const fileId = `doc:${docId}`;
        const target = get().openFiles.find((f) => f.id === fileId && f.kind === "doc");
        // 没开这个 tab / 状态已经一致：不写，zustand 不通知，面板不重渲染。
        if (!target || (target.favorited ?? false) === favorited) return;
        set((state) => ({
            openFiles: state.openFiles.map((f) =>
                f.id === fileId && f.kind === "doc" ? { ...f, favorited } : f,
            ),
        }));
    },

    closeOthers: (keepFileId: string, force?: boolean) => {
        const state = get();
        if (!state.openFiles.some((f) => f.id === keepFileId)) return true;
        if (!force) {
            const hasDirty = state.openFiles.some(
                (f) => f.id !== keepFileId && f.dirty,
            );
            if (hasDirty) return false;
        }
        const others = state.openFiles.filter((f) => f.id !== keepFileId);
        // Release Monaco TextModels for every non-kept tab BEFORE the store mutation.
        disposeFiles(others);
        set({
            openFiles: state.openFiles.filter((f) => f.id === keepFileId),
            // Keep the requested tab active; if it wasn't the active one,
            // promote it so the surviving single tab is clearly focused.
            activeFileId: keepFileId,
        });
        return true;
    },

    setActiveFile: (fileId: string) => {
        set({ activeFileId: fileId });
    },

    updateContent: (fileId: string, content: string) => {
        set((state) => ({
            openFiles: state.openFiles.map((f) =>
                f.id === fileId
                    ? {
                        ...f,
                        content,
                        dirty: content !== f.originalContent,
                        // Clear stale save error — user is editing to recover.
                        saveError: undefined,
                    }
                    : f,
            ),
        }));
    },

    setVirtualFileContent: (fileId: string, content: string, extras) => {
        set((state) => ({
            openFiles: state.openFiles.map((f) => {
                if (f.id !== fileId) return f;
                // Only virtual tabs may be mutated this way — callers
                // shouldn't reach into a real file's content through here.
                if (f.kind !== "diff" && f.kind !== "log") return f;
                return {
                    ...f,
                    content,
                    // Keep originalContent in lockstep so `dirty` stays
                    // false (matches openVirtualFile's seed semantics —
                    // virtual tabs are never dirty).
                    originalContent: content,
                    // Log pagination state — `loadedCommits` is the
                    // ever-growing cache, `displayedLimit` is the
                    // current window. Backward navigation only shrinks
                    // `displayedLimit`, never `loadedCommits`, so the
                    // user can re-flip forward without a refetch.
                    // `reachedEnd` is set when the server returned fewer
                    // commits than asked for — Next button then
                    // disables itself without losing the cache.
                    loadedCommits: extras?.loadedCommits ?? f.loadedCommits,
                    displayedLimit: extras?.displayedLimit ?? f.displayedLimit,
                    reachedEnd: extras?.reachedEnd ?? f.reachedEnd,
                };
            }),
        }));
    },

    updateDiffRefs: (fileId, baseRef, headRef) => {
        set((state) => ({
            openFiles: state.openFiles.map((f) =>
                f.id === fileId
                    ? {
                          ...f,
                          diffBaseRef: baseRef ?? f.diffBaseRef,
                          diffHeadRef: headRef ?? f.diffHeadRef,
                      }
                    : f,
            ),
        }));
    },

    /** Flip a diff tab between inline (default) and side-by-side.
     *  No-op for non-diff tabs — keeps the toggle from accidentally
     *  marking a real file or log tab as "diff mode set". */
    setDiffInlineMode: (fileId, inline) => {
        set((state) => ({
            openFiles: state.openFiles.map((f) =>
                f.id === fileId && f.kind === "diff"
                    ? { ...f, diffInlineMode: inline }
                    : f,
            ),
        }));
    },

    noteHostedAppSave: (fileId: string) => {
        set((state) => ({
            openFiles: state.openFiles.map((f) =>
                f.id === fileId ? { ...f, lastSavedAtMs: Date.now() } : f,
            ),
        }));
    },

    setOpenFileMode: (fileId, mode) => {
        set((state) => ({
            openFiles: state.openFiles.map((f) =>
                f.id === fileId ? { ...f, mode } : f,
            ),
        }));
    },

    saveFile: async (fileId: string) => {
        const file = get().openFiles.find((f) => f.id === fileId);
        // ADR-078: virtual diff/log/shell/url/attachment tabs are never saved.
        // kind === "doc" saves through the doc service (below); kind === "file"
        // through the workspace write path.
        if (!file || file.saving) return;
        if (file.kind !== "file" && file.kind !== "doc") return;

        // ── Doc-service Markdown save (optimistic concurrency) ──────────
        if (file.kind === "doc") {
            if (!file.docId || file.docVersion === undefined) return;
            // Imported entries have no Markdown body to PUT.
            if (file.docEntry && isImportedEntry(file.docEntry)) return;

            // Snapshot the bytes we PUT — edits typed while the request is in
            // flight must stay dirty against this baseline, not against the
            // post-await buffer (which would mark them clean without saving).
            const savedContent = file.content;
            const savedVersion = file.docVersion;

            set((state) => ({
                openFiles: state.openFiles.map((f) =>
                    f.id === fileId ? { ...f, saving: true, saveError: undefined } : f,
                ),
            }));
            try {
                const meta = await updateDoc(file.docId, {
                    base_version: savedVersion,
                    content: savedContent,
                });
                set((state) => ({
                    openFiles: state.openFiles.map((f) =>
                        f.id === fileId
                            ? {
                                ...f,
                                saving: false,
                                originalContent: savedContent,
                                dirty: f.content !== savedContent,
                                saveError: undefined,
                                docVersion: meta.version,
                                lastSavedAtMs: Date.now(),
                            }
                            : f,
                    ),
                }));
            } catch (e) {
                const conflict =
                    e instanceof DocApiError &&
                    (e.status === 409 || e.code === "version_conflict");
                const message = e instanceof Error ? e.message : String(e);
                log.error("[FileEditorStore] saveDoc failed:", e);
                set((state) => ({
                    openFiles: state.openFiles.map((f) =>
                        f.id === fileId
                            ? {
                                ...f,
                                saving: false,
                                saveError: conflict
                                    ? `version_conflict: ${message}`
                                    : message,
                            }
                            : f,
                    ),
                }));
            }
            return;
        }

        set((state) => ({
            openFiles: state.openFiles.map((f) =>
                f.id === fileId ? { ...f, saving: true, saveError: undefined } : f,
            ),
        }));

        try {
            // Route by file identity. A group `chat.md` and the shell risk
            // rules file both live outside any workspace, so neither can go
            // through the generic `/workspaces/file` write.
            const chatMdSession = isGroupChatMd(file.workspaceId)
                ? groupChatMdSessionId(file.relPath)
                : null;
            if (isGroupChatMd(file.workspaceId) && !chatMdSession) {
                // Sentinel workspace but a path we cannot parse — bail rather
                // than PUT to a wrong session.
                set((state) => ({
                    openFiles: state.openFiles.map((f) =>
                        f.id === fileId
                            ? { ...f, saving: false, saveError: "malformed group chat.md path" }
                            : f,
                    ),
                }));
                return;
            }
            const isRiskRules = isShellRiskRulesFile(file.workspaceId, file.relPath);
            const url = chatMdSession
                ? buildGroupChatMdUrl(chatMdSession)
                : isRiskRules
                    ? buildShellRiskRulesUrl(file.agentId)
                    : buildFileUrl(
                        file.agentId,
                        file.workspaceId,
                        file.relPath,
                        file.setupTarget,
                    );
            // The user-service chat-prompt route authenticates from the bearer
            // the Gateway forwards; workspace / agent saves ride the trusted
            // localhost surface and carry no token.
            const headers: Record<string, string> = { "Content-Type": "application/json" };
            if (chatMdSession) {
                const token = useAuthStore.getState().accessToken;
                if (token) headers.Authorization = `Bearer ${token}`;
            }
            const resp = await fetch(url, {
                method: "PUT",
                headers,
                body: JSON.stringify({ content: file.content }),
            });
            if (!resp.ok) {
                // Surface the error body so the editor toast can show a
                // useful message (e.g. TOML parse error from Runtime).
                const errText = await resp.text().catch(() => "");
                const saveError = errText || `HTTP ${resp.status}`;
                log.error("[FileEditorStore] saveFile failed:", resp.status, errText);
                set((state) => ({
                    openFiles: state.openFiles.map((f) =>
                        f.id === fileId ? { ...f, saving: false, saveError } : f,
                    ),
                }));
                return;
            }
            // ADR-058: parse the post-write disk metadata echoed by the
            // Runtime (modified RFC3339 + size) and stamp lastSavedAtMs
            // (Desktop local clock) for echo suppression in the
            // workspace fs-changed listener.
            const saved = (await resp.json().catch(() => ({}))) as {
                modified?: string;
                size?: number;
            };
            set((state) => ({
                openFiles: state.openFiles.map((f) =>
                    f.id === fileId
                        ? {
                            ...f,
                            saving: false,
                            originalContent: f.content,
                            dirty: false,
                            saveError: undefined,
                            ...(saved.modified !== undefined ? { diskModified: saved.modified } : {}),
                            ...(saved.size !== undefined ? { diskSize: saved.size } : {}),
                            lastSavedAtMs: Date.now(),
                            diskConflict: undefined,
                            diskDeleted: undefined,
                        }
                        : f,
                ),
            }));
        } catch (e) {
            log.error("[FileEditorStore] saveFile error:", e);
            set((state) => ({
                openFiles: state.openFiles.map((f) =>
                    f.id === fileId ? { ...f, saving: false, saveError: String(e) } : f,
                ),
            }));
        }
    },

    refreshFile: async (fileId: string, opts?: { skipIfDirty?: boolean }) => {
        const file = get().openFiles.find((f) => f.id === fileId);
        if (!file) return;
        // Only workspace files have a Gateway file endpoint to refresh against.
        if (file.kind !== "file") return;
        // A group `chat.md` has no workspace fs source; the settings panel owns
        // its freshness (a fresh GET on each open), so a disk refresh is a
        // no-op here rather than a 404 against `/workspaces/file`.
        if (isGroupChatMd(file.workspaceId)) return;
        // Skip if a load is already running (avoids interleaved responses
        // clobbering the in-flight state).
        if (file.loading) return;

        // The blob LRU must never outlive a disk reload — every preview
        // fed from it (documents, images) would keep showing stale bytes.
        invalidateWorkspaceFileBlob(file.agentId, file.workspaceId, file.relPath);

        // Document-preview tabs have no Monaco content to reload — the
        // bytes live in the blob LRU (invalidated above); bump the seq the
        // viewer's fetch effect depends on so the remounted fetch misses
        // the cache and re-reads through the Gateway raw route.
        if (isDocPreviewFile(file.fileName)) {
            set((state) => ({
                openFiles: state.openFiles.map((f) =>
                    f.id === fileId
                        ? {
                            ...f,
                            previewSeq: (f.previewSeq ?? 0) + 1,
                            diskConflict: undefined,
                            diskDeleted: undefined,
                        }
                        : f,
                ),
            }));
            return;
        }

        set((state) => ({
            openFiles: state.openFiles.map((f) =>
                f.id === fileId ? { ...f, loading: true } : f,
            ),
        }));

        try {
            const url = buildFileUrl(
                file.agentId,
                file.workspaceId,
                file.relPath,
                file.setupTarget,
            );
            const resp = await fetch(url);
            if (!resp.ok) {
                log.error("[FileEditorStore] refreshFile failed:", resp.status);
                set((state) => ({
                    openFiles: state.openFiles.map((f) =>
                        f.id === fileId ? { ...f, loading: false } : f,
                    ),
                }));
                return;
            }
            const data = (await resp.json()) as { content: string; size: number; mimeType: string; modified?: string };
            set((state) => ({
                openFiles: state.openFiles.map((f) => {
                    if (f.id !== fileId) return f;
                    // ADR-058 (review M-3): a reload triggered by an fs
                    // event must never clobber edits the user started
                    // while the fetch was in flight — skip instead of
                    // overwriting when the tab turned dirty meanwhile.
                    if (opts?.skipIfDirty && f.dirty) return { ...f, loading: false };
                    return {
                        ...f,
                        content: data.content,
                        originalContent: data.content,
                        mimeType: data.mimeType,
                        loading: false,
                        // The blob cache was invalidated at the top of
                        // refreshFile; bump the seq so blob-fed previews
                        // (image tabs) re-read the fresh bytes.
                        previewSeq: (f.previewSeq ?? 0) + 1,
                        // Resetting both content and originalContent means dirty must be false.
                        dirty: false,
                        // ADR-058: refresh resolves any pending disk
                        // conflict (the reload is now authoritative)
                        // and re-caches disk metadata.
                        diskModified: data.modified,
                        diskSize: data.size,
                        diskConflict: undefined,
                        diskDeleted: undefined,
                    };
                }),
            }));
        } catch (e) {
            log.error("[FileEditorStore] refreshFile error:", e);
            set((state) => ({
                openFiles: state.openFiles.map((f) =>
                    f.id === fileId ? { ...f, loading: false } : f,
                ),
            }));
        }
    },

    /**
     * Re-read a doc-service tab from the doc service (tab right-click →
     * Refresh). Two feeds, two paths — mirroring how `openDocEntry` loads
     * them in the first place:
     *
     * - Markdown body: a fresh `getDoc` replaces content + baseline, exactly
     *   like the initial load. Read-only tabs are never dirty, so no
     *   discard-confirmation is needed.
     * - Imported entry (pdf / docx / xlsx / pptx / image): the bytes live in
     *   the shared blob LRU under the `__doc__` sentinel coordinates; the
     *   body never goes through `content`. Invalidate that cache entry and
     *   bump `previewSeq` — the same two-step `refreshFile` uses for
     *   workspace document tabs — so the mounted viewer re-fetches.
     */
    refreshDoc: async (fileId: string) => {
        const file = get().openFiles.find((f) => f.id === fileId);
        if (!file || file.kind !== "doc" || !file.docId || file.loading) return;
        const entry = file.docEntry;
        if (entry && isImportedEntry(entry)) {
            invalidateDocFileBlob(entry);
            set((state) => ({
                openFiles: state.openFiles.map((f) =>
                    f.id === fileId ? { ...f, previewSeq: (f.previewSeq ?? 0) + 1 } : f,
                ),
            }));
            return;
        }
        set((state) => ({
            openFiles: state.openFiles.map((f) =>
                f.id === fileId ? { ...f, loading: true } : f,
            ),
        }));
        try {
            const read = await getDoc(file.docId);
            set((state) => ({
                openFiles: state.openFiles.map((f) =>
                    f.id === fileId
                        ? { ...f, ...docReadPatch(read), dirty: false, saveError: undefined }
                        : f,
                ),
            }));
        } catch (e: unknown) {
            log.warn(`[fileEditor] refreshDoc ${file.docId} failed:`, e);
            const message = e instanceof Error ? e.message : String(e);
            set((state) => ({
                openFiles: state.openFiles.map((f) =>
                    f.id === fileId ? { ...f, loading: false, saveError: message } : f,
                ),
            }));
        }
    },

    clearDiskConflict: (fileId: string) => {
        set((state) => ({
            openFiles: state.openFiles.map((f) =>
                f.id === fileId ? { ...f, diskConflict: undefined, diskDeleted: undefined } : f,
            ),
        }));
    },

    closeAllFiles: (force?: boolean) => {
        const state = get();
        if (!force && state.openFiles.some((f) => f.dirty)) return false;
        // Release Monaco TextModels for every open tab BEFORE the store mutation.
        disposeFiles(state.openFiles);
        set({ openFiles: [], activeFileId: null });
        return true;
    },

    closeCleanFiles: () => {
        const state = get();
        const clean = state.openFiles.filter((f) => !f.dirty);
        if (clean.length === 0) return 0;
        // Same disposal contract as closeAllFiles: TextModels released BEFORE
        // the mutation, and only for the tabs actually being closed.
        disposeFiles(clean);
        const dirty = state.openFiles.filter((f) => f.dirty);
        set({
            openFiles: dirty,
            activeFileId: dirty.some((f) => f.id === state.activeFileId)
                ? state.activeFileId
                : (dirty[0]?.id ?? null),
        });
        return clean.length;
    },

    openUrl: (agentId: string, url: string) => {
        const normalized = normalizeUrl(url);
        if (!normalized) {
            log.warn("[FileEditorStore] openUrl — skipping invalid URL:", url);
            return;
        }

        // Use the URL itself as a unique file ID (scoped to agent)
        const fileId = `${agentId}:url:${normalized}`;
        const existing = get().openFiles.find((f) => f.id === fileId);
        if (existing) {
            // Already open — just activate it
            set({ activeFileId: fileId });
            return;
        }

        const fileName = new URL(normalized).hostname; // e.g. "example.com"
        const newFile: OpenFile = {
            id: fileId,
            agentId,
            workspaceId: "",
            relPath: normalized,
            fileName,
            content: "",
            originalContent: "",
            loading: false,
            saving: false,
            language: "plaintext",
            dirty: false,
            mode: "preview",
            kind: "url",
            url: normalized,
        };

        set((state) => ({
            openFiles: [...state.openFiles, newFile],
            activeFileId: fileId,
        }));
    },
}));

/**
 * Real workspace-relative path for an OpenFile.
 *
 * Virtual tabs (`kind === "diff" | "log" | "attachment"`) prefix `relPath`
 * with the kind for monaco URI disambiguation (see `openVirtualFile` /
 * `openAttachmentPreview`), so consumers that need the user-facing path —
 * FileTree locate, banner display, tab tooltip — must strip the prefix via
 * this helper. For `file` / `url` tabs `relPath` is already the workspace
 * path.
 */
export function sourceRelPath(file: Pick<OpenFile, "kind" | "relPath">): string {
    if (file.kind === "diff" || file.kind === "log" || file.kind === "attachment") {
        return file.relPath.replace(/^(diff|log|attachment):/, "");
    }
    return file.relPath;
}
