/**
 * FileEditorPanel — document preview branch wiring.
 *
 * Pins the contract of the remote-file-preview plan at the panel level:
 *
 *   1. document tabs (pdf / docx / pptx / xlsx / xls, plus legacy doc/ppt
 *      and csv *in preview mode*) are intercepted by the document branch
 *      and route to their viewer / install panel — never to Monaco /
 *      MarkdownPreview / the image viewer, which would render the
 *      deliberately-empty `content` buffer;
 *   1b. Office formats without a craft app show CraftInstallPanel (no
 *      Office→PDF convert path); PDF and CSV keep their built-in viewers;
 *   2. document tabs carry no Monaco path at all: .pdf in EDIT mode still
 *      reaches the viewer (DOC_SOURCE_HIDDEN_RE), while csv in edit mode
 *      stays in Monaco (its content is real text);
 *   3. the PDF viewer receives the five-prop `ViewerFileProps`
 *      (agentId / workspaceId / relPath / fileName / previewSeq) so it can
 *      fetch bytes itself and react to fs-watch bumps.
 *
 * Everything heavy is stubbed exactly as in
 * `FileEditorPanel.imagePreview.test.tsx`.
 */

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, cleanup, fireEvent } from "@testing-library/react";

const h = vi.hoisted(() => ({
  viewerProps: [] as Array<{ testid: string; props: Record<string, unknown> }>,
  /** Entries the doc byte-viewer panel was asked to render. */
  docPreviewEntries: [] as Array<Record<string, unknown>>,
  editorState: {
    openFiles: [] as Array<Record<string, unknown>>,
    activeFileId: null as string | null,
    setActiveFile: vi.fn(),
    updateContent: vi.fn(),
    saveFile: vi.fn(),
    closeFile: vi.fn(),
    closeOthers: vi.fn(),
    closeAllFiles: vi.fn(),
    refreshFile: vi.fn(),
    refreshDoc: vi.fn(),
    openFile: vi.fn(),
    openPreview: vi.fn(),
  },
  chatState: {
    addAttachedContext: vi.fn(),
    getActiveSessionId: vi.fn(() => null),
    agentStates: {} as Record<string, unknown>,
  },
  agentState: { selectedAgentId: null as string | null, agents: {} as Record<string, unknown> },
  workspaceState: { sessionWorkspaceMap: {} as Record<string, string>, requestLocate: vi.fn() },
  layoutState: { hostedAppsEpoch: 0, bumpHostedAppsEpoch: vi.fn() },
  settingsState: { theme: "light" as string, fontSize: 14, osTheme: "light" as string },
  gitState: { isExpanded: vi.fn(() => false) },
  editorStatusState: {
    cursor: { line: 1, column: 1 },
    selectedCount: 0,
    resetToIdle: vi.fn(),
    setCursor: vi.fn(),
    setSelectedCount: vi.fn(),
  },
  treeState: { getNode: vi.fn(() => null) },
  blobHook: vi.fn(),
}));

vi.mock("@monaco-editor/react", () => ({
  default: () => null,
  Editor: () => null,
  DiffEditor: () => null,
}));

vi.mock("../../lib/monacoBootstrap", () => ({ initMonaco: () => Promise.resolve() }));
vi.mock("./lspProviders", () => ({
  registerLspProviders: () => () => {},
  disposeModelForFile: () => {},
  unpinPreviewModel: () => {},
}));
vi.mock("../../hooks/useLspClientPool", () => ({
  useLspClientPool: () => ({ activeStatus: null, activeStatusMessage: "", activeClient: null }),
}));

function selectorStore<T>(state: T) {
  return Object.assign((selector: (s: T) => unknown) => selector(state), {
    getState: () => state,
  });
}

vi.mock("../../stores/fileEditorStore", () => ({
  registerFileDisposer: () => () => {},
  useFileEditorStore: selectorStore(h.editorState),
  sourceRelPath: (file: { kind: string; relPath: string }) =>
    file.kind === "diff" || file.kind === "log"
      ? file.relPath.replace(/^(diff|log):/, "")
      : file.relPath,
}));
vi.mock("../../stores/chatStore", () => ({ useChatStore: selectorStore(h.chatState) }));
vi.mock("../../stores/agentStore", () => ({ useAgentStore: selectorStore(h.agentState) }));
vi.mock("../../stores/workspaceStore", () => ({ useWorkspaceStore: selectorStore(h.workspaceState) }));
vi.mock("../../stores/layoutStore", () => ({ useLayoutStore: selectorStore(h.layoutState) }));
vi.mock("../../stores/settingsStore", () => ({ useSettingsStore: selectorStore(h.settingsState) }));
vi.mock("../../stores/editorStatusStore", () => ({
  // The status footer subscribes to this store as a hook (cursor +
  // selection), so the mock must be callable with a selector — the same
  // shape `selectorStore` gives the other stores.
  useEditorStatusStore: selectorStore(h.editorStatusState),
}));
vi.mock("../../stores/fileTree", () => ({
  useFileTreeStore: { getState: () => h.treeState },
  treeKey: (a: string, w: string, p: string) => `${a}\u0000${w}\u0000${p}`,
  isReadyNode: () => false,
  getCachedWorkspaceRoot: () => "/root/ws",
}));
vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({
    t: (key: string, params?: Record<string, unknown>) =>
      params ? `${key} ${JSON.stringify(params)}` : key,
  }),
}));
vi.mock("../../lib/logger", () => ({
  log: { trace: () => {}, debug: () => {}, info: () => {}, warn: () => {}, error: () => {} },
}));
vi.mock("../../lib/config", () => ({
  getGatewayUrl: () => "http://gw.test",
  DEFAULT_GATEWAY_URL: "http://gw.test",
}));
vi.mock("../../lib/apps-api", () => ({
  listApps: () => Promise.resolve([]),
}));
vi.mock("../../lib/chatComposerBridge", () => ({
  insertIntoChatComposer: vi.fn(),
  attachImageToChatComposer: vi.fn(),
}));

vi.mock("./ImageViewer", () => ({ ImageViewer: () => null }));
// The blob hook is stubbed (the image branch calls it unconditionally at
// top level); document branches fetch inside their own viewers.
vi.mock("../../hooks/useWorkspaceFileBlob", () => ({
  useWorkspaceFileBlob: h.blobHook,
}));
vi.mock("./LspDocumentTracker", () => ({ LspDocumentTracker: () => null }));
vi.mock("./MarkdownPreviewView", () => ({ MarkdownPreviewView: () => null }));
vi.mock("./UrlPreviewView", () => ({ UrlPreviewView: () => null }));
vi.mock("./WorkspaceHtmlPreview", () => ({ WorkspaceHtmlPreview: () => null }));
vi.mock("./GoToFilePalette", () => ({ GoToFilePalette: () => null }));
vi.mock("./SymbolSearchPanel", () => ({ SymbolSearchPanel: () => null }));
vi.mock("../common/ScrollableTabBar", () => ({ ScrollableTabBar: () => null }));
vi.mock("../common/tab", () => ({ TabItem: () => null }));
vi.mock("../common/SetiIcon", () => ({ SetiIcon: () => null }));
vi.mock("../common/Tooltip", () => ({ Tooltip: () => null }));
vi.mock("../workspace/FileTree/fileIcons", () => ({ getFileIcon: () => null }));
// The doc byte-viewer panel answers "which renderer owns an imported entry".
// What it does internally is `DocFilePreview.test.tsx`'s concern.
vi.mock("../../views/doc/DocFilePreview", () => ({
  DocFilePreview: ({ entry }: { entry: Record<string, unknown> }) => {
    h.docPreviewEntries.push(entry);
    return <div data-testid="doc-file-preview" />;
  },
}));
vi.mock("../../views/doc/DocMarkdownView", () => ({
  DocMarkdownView: () => <div data-testid="doc-markdown-view" />,
}));

// The lazy document viewers → recording stubs. `vi.mock` also intercepts
// the dynamic `import()` behind `React.lazy`, so the panel resolves to
// these instead of the real (parser-loading) components.
vi.mock("./PdfViewer", () => ({
  default: (props: Record<string, unknown>) => {
    h.viewerProps.push({ testid: "pdf-viewer", props });
    return <div data-testid="pdf-viewer" />;
  },
}));
vi.mock("./SheetViewer", () => ({
  default: (props: Record<string, unknown>) => {
    h.viewerProps.push({ testid: "sheet-viewer", props });
    return <div data-testid="sheet-viewer" />;
  },
}));
vi.mock("./UnsupportedDocViewer", () => ({
  default: (props: Record<string, unknown>) => {
    h.viewerProps.push({ testid: "unsupported-viewer", props });
    return <div data-testid="unsupported-viewer" />;
  },
}));
vi.mock("./CraftInstallPanel", () => ({
  CraftInstallPanel: (props: { fileName: string }) => {
    h.viewerProps.push({ testid: "craft-install-panel", props });
    return <div data-testid="craft-install-panel">{props.fileName}</div>;
  },
}));

import { FileEditorPanel } from "./FileEditorPanel";

/** A loaded document tab: `content` EMPTY by design (the store skips the
 *  base64 JSON read for these), exactly as the real tabs arrive. */
function docFile(name: string, relBase: string, overrides: Record<string, unknown> = {}) {
  return {
    id: `a1:ws1:${relBase}`,
    agentId: "a1",
    workspaceId: "ws1",
    relPath: relBase,
    fileName: name,
    content: "",
    originalContent: "",
    loading: false,
    saving: false,
    language: "plaintext",
    dirty: false,
    mode: "preview",
    kind: "file",
    mimeType: "application/octet-stream",
    previewSeq: 3,
    ...overrides,
  };
}

function renderWith(file: Record<string, unknown>) {
  h.editorState.openFiles = [file];
  h.editorState.activeFileId = file.id as string;
  render(<FileEditorPanel width={800} />);
}

const latest = () => h.viewerProps.at(-1) as { testid: string; props: Record<string, unknown> };

beforeEach(() => {
  cleanup();
  h.viewerProps.length = 0;
  h.docPreviewEntries.length = 0;
  h.agentState.selectedAgentId = null;
  h.editorState.openFiles = [];
  h.editorState.activeFileId = null;
  h.blobHook.mockReset();
  h.blobHook.mockImplementation(() => ({
    blob: null,
    blobUrl: null,
    mime: null,
    loading: false,
    error: null,
    retry: vi.fn(),
  }));
});

describe("FileEditorPanel document preview branch", () => {
  it("routes a PDF tab to the lazy PdfViewer with the viewer props", async () => {
    renderWith(docFile("report.pdf", "docs/report.pdf", { mimeType: "application/pdf" }));
    const el = await screen.findByTestId("pdf-viewer");
    expect(el).toBeTruthy();
    expect(latest().props).toMatchObject({
      agentId: "a1",
      workspaceId: "ws1",
      relPath: "docs/report.pdf",
      fileName: "report.pdf",
      previewSeq: 3,
    });
    // No empty-buffer fallbacks were consulted (image / sheet viewers).
    expect(screen.queryByTestId("image-viewer")).toBeNull();
    expect(screen.queryByTestId("sheet-viewer")).toBeNull();
  });

  it("hides the Monaco path from document tabs: a .pdf in EDIT mode still reaches the viewer", async () => {
    renderWith(docFile("report.pdf", "docs/report.pdf", { mode: "edit" }));
    expect(await screen.findByTestId("pdf-viewer")).toBeTruthy();
  });

  it("routes xlsx and xls to the craft install panel when GridCraft is missing", async () => {
    renderWith(docFile("budget.xlsx", "docs/budget.xlsx"));
    expect(await screen.findByTestId("craft-install-panel")).toBeTruthy();
    expect(latest().props).toMatchObject({ fileName: "budget.xlsx" });
    expect(screen.queryByTestId("sheet-viewer")).toBeNull();
    cleanup();
    h.viewerProps.length = 0;
    renderWith(docFile("legacy.xls", "docs/legacy.xls", { mode: "edit" }));
    expect(await screen.findByTestId("craft-install-panel")).toBeTruthy();
    expect(screen.queryByTestId("sheet-viewer")).toBeNull();
  });

  it("routes csv to the sheet viewer in preview mode only — edit mode stays Monaco", async () => {
    renderWith(docFile("data.csv", "docs/data.csv"));
    expect(await screen.findByTestId("sheet-viewer")).toBeTruthy();
    h.viewerProps.length = 0;
    renderWith(
      docFile("data.csv", "docs/data2.csv", {
        id: "a1:ws1:docs/data2.csv",
        mode: "edit",
        content: "a,b\n1,2",
      }),
    );
    // Let any lazy resolution settle, then assert no viewer mounted.
    await new Promise((r) => setTimeout(r, 0));
    expect(h.viewerProps).toHaveLength(0);
  });

  it("routes docx and pptx to the craft install panel when the app is missing", async () => {
    renderWith(docFile("paper.docx", "docs/paper.docx"));
    expect(await screen.findByTestId("craft-install-panel")).toBeTruthy();
    expect(latest().props).toMatchObject({ fileName: "paper.docx" });
    h.viewerProps.length = 0;
    renderWith(docFile("deck.pptx", "docs/deck.pptx"));
    expect(await screen.findByTestId("craft-install-panel")).toBeTruthy();
    expect(latest().props).toMatchObject({ fileName: "deck.pptx" });
  });

  it("routes legacy .doc / .ppt to the craft install panel too", async () => {
    renderWith(docFile("old.doc", "docs/old.doc"));
    expect(await screen.findByTestId("craft-install-panel")).toBeTruthy();
    cleanup();
    h.viewerProps.length = 0;
    renderWith(docFile("old.ppt", "docs/old.ppt"));
    expect(await screen.findByTestId("craft-install-panel")).toBeTruthy();
  });

  it("leaves a plain PDF tab on the native viewer (no craft install gate)", async () => {
    renderWith(docFile("report.pdf", "docs/report.pdf", { mimeType: "application/pdf" }));
    expect(await screen.findByTestId("pdf-viewer")).toBeTruthy();
    expect(screen.queryByTestId("craft-install-panel")).toBeNull();
  });

  it("opens the tab's own context menu on a right-click anywhere in the preview", async () => {
    renderWith(docFile("report.pdf", "docs/report.pdf", { mimeType: "application/pdf" }));
    fireEvent.contextMenu(await screen.findByTestId("pdf-viewer"), { clientX: 10, clientY: 20 });
    // Labels are the tab menu's, not a new preview-only list.
    expect(await screen.findByText("workspace.contextMenu.addToChat")).toBeTruthy();
    expect(screen.getByText("fileEditor.refresh")).toBeTruthy();
    expect(screen.getByText("fileEditor.close")).toBeTruthy();
    expect(screen.getByText("fileEditor.closeAll")).toBeTruthy();
  });
});

/**
 * The `kind: "doc"` branch — an online doc-library entry opened as an editor
 * tab (`fileEditorStore.openDocEntry`).
 *
 * Two shapes arrive here and they must NOT be served by the same renderer:
 * a Markdown document has a fetched body, an imported file (pdf / docx /
 * xlsx / pptx / image) has none — it renders through the doc preview panel,
 * which fetches bytes and picks the viewer. Serving an imported entry with
 * the Markdown renderer is precisely the reported "clicking a docx does
 * nothing" bug: the pane is blank because `content` is empty by design.
 */
describe("FileEditorPanel doc-entry tab", () => {
  it("renders an imported entry in this tab, not through DocFilePreview", async () => {
    const entry = { docId: "doc-7", path: "研发/季度报告.docx", name: "季度报告", ext: "docx" };
    renderWith({
      id: "doc:doc-7",
      agentId: "",
      workspaceId: "",
      relPath: "doc:研发/季度报告.docx",
      fileName: "季度报告.docx",
      content: "",
      originalContent: "",
      loading: false,
      saving: false,
      language: "plaintext",
      dirty: false,
      mode: "preview",
      kind: "doc",
      docId: "doc-7",
      docEntry: entry,
    });
    // Docx with no craft app installed: the install panel, mounted by this
    // tab. Office formats have no local convert path (this file's contract
    // 1b), so the byte-viewer panel is not what answers.
    expect(await screen.findByTestId("craft-install-panel")).toBeTruthy();
    // And specifically not DocFilePreview: its craft path auto-navigates via
    // DocOpenInHostedApp — right for the Docs workbench, wrong for the
    // right-rail Docs source that opens into the chat editor column.
    expect(h.docPreviewEntries).toHaveLength(0);
    expect(screen.queryByTestId("doc-file-preview")).toBeNull();
    // The Markdown renderer must be nowhere near an imported entry.
    expect(screen.queryByTestId("doc-markdown-view")).toBeNull();
  });

  it("keeps a Markdown doc tab on the Markdown renderer", async () => {
    renderWith({
      id: "doc:doc-8",
      agentId: "",
      workspaceId: "",
      relPath: "doc:研发/纪要.md",
      fileName: "纪要.md",
      content: "# 正文",
      originalContent: "# 正文",
      loading: false,
      saving: false,
      language: "markdown",
      dirty: false,
      mode: "preview",
      kind: "doc",
      docId: "doc-8",
      docEntry: { docId: "doc-8", path: "研发/纪要.md", name: "纪要", ext: null },
    });
    expect(await screen.findByTestId("doc-markdown-view")).toBeTruthy();
    expect(screen.queryByTestId("doc-file-preview")).toBeNull();
  });
});
