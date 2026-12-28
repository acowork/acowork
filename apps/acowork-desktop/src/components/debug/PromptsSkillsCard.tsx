// Prompts & Skills card (Setup panel).
//
// Browses the two editable subtrees of the agent package (`prompts/` and
// `skills/`) through the restricted `__agent_package__` workspace API — the
// same tree / read / write plumbing the workspace Explorer uses, so a file
// opens in the Monaco file tab and Save goes back through the standard
// workspace file endpoint. The header's reload button pushes the on-disk
// content into the live agent (`POST /agents/{id}/prompts/reload`, which also
// rebuilds the skill registry).
//
// Named for what the panel tunes, not for where the bytes live: "package
// files" leaked the storage layout into the UI, while the operator's question
// is always "which prompt / which skill am I editing?". The `__agent_package__`
// workspace id stays in the code — that IS the storage fact this card reads.
//
// ADR-135 D15/D18: when Setup targets a child (`setupTarget`), the same
// workspace id is kept but every tree/file/reload/reset URL carries
// `?subagent=` so Runtime resolves the child definition root
// (`SubagentEntry.package_dir`) instead of the primary package.
//
// Card grammar: SettingsSection (Settings dialog clean style) + inset file
// rows. The tree opens already expanded (see AUTO_EXPAND_DEPTH) — a collapsed
// tree showed two rows ("prompts", "skills") inside a 600px-tall dialog pane,
// which reads as an empty card and costs a click before every edit. The body
// keeps a viewport-relative cap so a 30-skill package still cannot push the
// rest of the page away.
import { useCallback, useEffect, useRef, useState } from "react";
import { FileText, Folder, FolderOpen, Loader2, RefreshCw, RotateCcw } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { useAgentStore } from "../../stores/agentStore";
import { useDebugStore } from "../../stores/debugStore";
import { useFileEditorStore } from "../../stores/fileEditorStore";
import { useLayoutStore } from "../../stores/layoutStore";
import { fetchTreeNode, useFileTreeStore } from "../../stores/fileTree/fileTreeStore";
import type { TreeEntry } from "../../stores/fileTree/types";
import { getGatewayUrl } from "../../lib/config";
import { withSetupTargetQuery } from "../../lib/setupTarget";
import { cn } from "../../lib/utils";
import { ListRow, EmptyState } from "../common/list";
import { ConfirmDialog } from "../common/ConfirmDialog";
import {
  SettingsBlock,
  SettingsSection,
} from "../settings/SettingsSection";

const PACKAGE_WORKSPACE = "__agent_package__";

// Per-level indent, capped at 3 levels — see the header note. Files take one
// extra step (16px, exactly the icon column) so their `FileText` glyph lands
// under their parent directory's name rather than under its folder icon —
// the same 14px-per-level + icon-column offset the Doc sidebar tree uses.
const DEPTH_INDENT = ["pl-3", "pl-6", "pl-9"] as const;
const FILE_INDENT_BUMP = "pl-7";

/** Directories at this depth or shallower start open: `prompts/` and `skills/`
 *  themselves, plus each skill folder, so every editable file (`prompts/*.md`,
 *  `skills/<name>/SKILL.md`) is on screen with zero clicks. Deeper nesting
 *  (`references/`, `assets/`) stays folded — those trees can be long, and the
 *  files an operator comes here to edit never live that deep. */
const AUTO_EXPAND_DEPTH = 1;

/** Header icon-button fill, shared by the card's two trailing actions (`reset`
 *  and `reload`) so the pair reads as one control group: same hit area, same
 *  hover, same disabled state. Duplicating this string is how one of the two
 *  drifts and the buttons stop lining up. */
const ICON_BUTTON_CLASS =
  "rounded p-1 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary disabled:opacity-50 disabled:hover:bg-transparent dark:hover:bg-[var(--color-accent)]/15 dark:disabled:hover:bg-transparent";

/** Translator passed down explicitly: FileNode recurses, so it has to stay a
 *  module-level component (a closure defined inside PromptsSkillsCard would remount
 *  every node on each render) yet still needs the locale-aware lookup for its
 *  empty-directory state. */
type Translate = ReturnType<typeof useTranslation>["t"];

function FileNode({
  agentId,
  entry,
  parentPath,
  depth,
  selectedPath,
  onSelect,
  onCollapse,
  setupTarget,
  t,
}: {
  agentId: string;
  entry: TreeEntry;
  parentPath: string;
  depth: number;
  selectedPath: string | null;
  onSelect: (relPath: string) => void;
  onCollapse: (dirPath: string) => void;
  setupTarget: string | null;
  t: Translate;
}) {
  const [expanded, setExpanded] = useState(depth <= AUTO_EXPAND_DEPTH);
  const [state, setState] = useState<{ loading: boolean; entries: TreeEntry[] }>({ loading: false, entries: [] });
  // One fetch per directory, however many times it is collapsed and reopened.
  // A failed load clears the flag, so reopening retries.
  const requested = useRef(false);
  const path = parentPath ? `${parentPath}/${entry.name}` : entry.name;
  const isDir = entry.type === "directory";
  const openFile = useFileEditorStore((s) => s.openFile);
  const isSelected = selectedPath === path;
  const indent = isDir
    ? DEPTH_INDENT[Math.min(depth, DEPTH_INDENT.length - 1)]
    : // One icon column deeper than the directory that contains it.
      cn(DEPTH_INDENT[Math.min(depth, DEPTH_INDENT.length - 1)], FILE_INDENT_BUMP);

  // Loading is driven by the expanded state, not by the click: a directory
  // that starts open needs the same fetch a clicked one gets. Reset the
  // one-shot flag when Setup retargets so the new definition root is listed.
  useEffect(() => {
    requested.current = false;
    setState({ loading: false, entries: [] });
    setExpanded(depth <= AUTO_EXPAND_DEPTH);
  }, [setupTarget, depth]);

  useEffect(() => {
    if (!isDir || !expanded || requested.current) return;
    requested.current = true;
    setState({ loading: true, entries: [] });
    void fetchTreeNode(agentId, PACKAGE_WORKSPACE, path, setupTarget).then((node) => {
      const loaded = node.kind === "ready" || node.kind === "stale";
      if (!loaded) requested.current = false;
      setState({ loading: false, entries: loaded ? node.entries : [] });
    });
  }, [agentId, expanded, isDir, path, setupTarget]);

  const toggle = useCallback(() => {
    const willExpand = !expanded;
    setExpanded(willExpand);
    if (!willExpand) onCollapse(path);
  }, [expanded, onCollapse, path]);

  // Click grammar mirrors the workspace Explorer file tree
  // (`components/workspace/FileTree/FileTreeNode.tsx`): directories toggle on
  // a single click, files SELECT on a single click and OPEN on a double click.
  // Single-click-to-open felt like the tree was skipping a step — and it is the
  // gesture the user already builds up on the workspace tree, which must stay
  // the benchmark for "what a file row does here".
  const handleClick = useCallback(() => {
    if (isDir) toggle();
    else onSelect(path);
  }, [isDir, onSelect, path, toggle]);

  const handleDoubleClick = useCallback(() => {
    if (isDir) return;
    // Deliberately NOT the Explorer's `isWorkspacePreviewable` branch: every
    // file under `prompts/` and `skills/` is Markdown, which that rule routes
    // to preview mode — where Save is disabled (FileEditorPanel). This card
    // exists to edit and save these files, so they always open in Monaco.
    void openFile(agentId, PACKAGE_WORKSPACE, path, undefined, setupTarget);
    // 文件在主区的 tab 里打开，而这棵树长在 Setup 弹框里 —— 弹框不收起，用户
    // 只看到"双击了没反应"。收起是这颗双击唯一的可见结果。
    useLayoutStore.getState().setPanelsDialogOpen(false);
  }, [agentId, isDir, openFile, path, setupTarget]);

  return (
    <div>
      <ListRow
        surface="inset"
        selected={isSelected}
        onClick={handleClick}
        onDoubleClick={handleDoubleClick}
        ariaLabel={path}
        className={`${indent} gap-1.5 py-1 text-11 ${isSelected ? "text-text" : "text-text-secondary"}`}
        leading={
          // Expansion is carried by the folder's own open/closed silhouette —
          // no chevron layered on top. Same grammar as the left-nav Doc tree
          // (`views/doc/DocTreeSidebar.tsx`): one icon per row, so the
          // leading slot is a single svg (Tailwind's preflight makes svg a
          // block element — siblings here would stack vertically, which is
          // how an earlier revision of this card rendered).
          state.loading ? (
            <Loader2 size={14} className="shrink-0 animate-spin text-text-tertiary" />
          ) : isDir ? (
            expanded ? (
              <FolderOpen size={14} className="shrink-0 text-text-tertiary" />
            ) : (
              <Folder size={14} className="shrink-0 text-text-tertiary" />
            )
          ) : (
            <FileText size={14} className="shrink-0 text-text-tertiary" />
          )
        }
      >
        <span className="truncate">{entry.name}</span>
      </ListRow>
      {expanded && isDir && (
        <>
          {state.loading ? (
            <div className="flex items-center gap-1.5 pl-6 py-1 text-10 text-text-tertiary">
              <Loader2 className="h-3 w-3 animate-spin" />
            </div>
          ) : state.entries.length === 0 ? (
            <EmptyState message={t("debugFiles.emptyDir")} className="pl-6" />
          ) : (
            state.entries.map((child) => (
              <FileNode
                key={`${path}/${child.name}`}
                agentId={agentId}
                entry={child}
                parentPath={path}
                depth={depth + 1}
                selectedPath={selectedPath}
                onSelect={onSelect}
                onCollapse={onCollapse}
                setupTarget={setupTarget}
                t={t}
              />
            ))
          )}
        </>
      )}
    </div>
  );
}

export function PromptsSkillsCard() {
  const { t } = useTranslation();
  const debugAgentId = useDebugStore((s) => s.debugAgentId);
  const selectedAgentId = useAgentStore((s) => s.selectedAgentId);
  const agentId = debugAgentId ?? selectedAgentId;
  const setupTarget = useLayoutStore((s) => s.setupTarget);
  const [entries, setEntries] = useState<TreeEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [reloading, setReloading] = useState(false);
  const [resetting, setResetting] = useState(false);
  const [confirmReset, setConfirmReset] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Single-click selection target (Explorer file-tree grammar: click selects,
  // double click opens). Card-local: the workspace Explorer keeps its own in
  // FileTree, and there is no reason for the two trees to share one.
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const invalidateTree = useFileTreeStore((s) => s.invalidate);

  // Switching agents / Setup targets invalidates the selection — the
  // highlighted path belongs to the previously browsed package.
  useEffect(() => {
    setSelectedPath(null);
  }, [agentId, setupTarget]);

  // Collapsing a subtree must clear the selection when the selected file lived
  // inside it, or the highlight survives on a row that is no longer on screen
  // and reappears stale the next time that directory is opened.
  const collapseUnder = useCallback((dirPath: string) => {
    setSelectedPath((current) =>
      current !== null && current.startsWith(`${dirPath}/`) ? null : current,
    );
  }, []);

  const refresh = useCallback(async () => {
    if (!agentId) {
      setEntries([]);
      return;
    }
    setLoading(true);
    setError(null);
    const node = await fetchTreeNode(agentId, PACKAGE_WORKSPACE, "", setupTarget);
    if (node.kind === "ready" || node.kind === "stale") setEntries(node.entries);
    else {
      setEntries([]);
      if (node.kind === "error") setError(t("debugFiles.loadError"));
    }
    setLoading(false);
  }, [agentId, setupTarget, t]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const reload = useCallback(async () => {
    if (!agentId) return;
    setReloading(true);
    setError(null);
    try {
      const response = await fetch(
        withSetupTargetQuery(
          `${getGatewayUrl()}/api/agents/${agentId}/prompts/reload`,
          setupTarget,
        ),
        {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: "{}",
        },
      );
      if (!response.ok) throw new Error(`${response.status} ${response.statusText}`);
      invalidateTree(agentId);
      await refresh();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setReloading(false);
    }
  }, [agentId, invalidateTree, refresh, setupTarget]);

  // The mirror of `reload`: the framework's built-in bytes are written over the
  // prompt file it owns — only the chat subagent has one
  // (`subagents/chat/prompts/system.md`, ADR-135 D18). It is the only way a
  // Runtime upgrade's improved default reaches an installed definition, which
  // is seeded once and never overwritten.
  //
  // Confirm first: the bytes on disk are the operator's, and this deletes them.
  const reset = useCallback(async () => {
    if (!agentId) return;
    setResetting(true);
    setError(null);
    try {
      const response = await fetch(
        withSetupTargetQuery(
          `${getGatewayUrl()}/api/agents/${agentId}/prompts/reset`,
          setupTarget,
        ),
        {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: "{}",
        },
      );
      if (!response.ok) throw new Error(`${response.status} ${response.statusText}`);
      invalidateTree(agentId);
      await refresh();
    } catch (cause) {
      const detail = cause instanceof Error ? cause.message : String(cause);
      setError(`${t("debugFiles.resetFailed")} (${detail})`);
    } finally {
      setResetting(false);
      setConfirmReset(false);
    }
  }, [agentId, invalidateTree, refresh, setupTarget, t]);

  const busy = reloading || resetting;
  // ADR-135 D18: only the chat subagent owns a framework default prompt — the
  // primary definition and every other child answer `unsupported`, so the
  // button would only ever fail.
  const canReset = setupTarget === "chat";

  return (
    <>
      <SettingsSection
        title={t("debugFiles.title")}
        trailing={
          <div className="flex items-center gap-0.5">
            {canReset && (
              <button
                type="button"
                disabled={!agentId || busy}
                onClick={() => setConfirmReset(true)}
                aria-label={t("debugFiles.reset")}
                title={t("debugFiles.reset")}
                className={ICON_BUTTON_CLASS}
              >
                <RotateCcw className={`h-3.5 w-3.5 ${resetting ? "animate-spin" : ""}`} />
              </button>
            )}
            <button
              type="button"
              disabled={!agentId || busy}
              onClick={() => void reload()}
              aria-label={t("debugFiles.reload")}
              title={t("debugFiles.reload")}
              className={ICON_BUTTON_CLASS}
            >
              <RefreshCw className={`h-3.5 w-3.5 ${reloading ? "animate-spin" : ""}`} />
            </button>
          </div>
        }
      >
        <SettingsBlock className="!px-0 !py-1">
          {/* ponytail: fixed 240px (`max-h-60`) left most of the dialog pane
              empty, so the cap is now viewport-relative. It is still a cap, not
              a fill: this card lives inside the page's own scroller
              (AgentSetupTab), which cannot hand it "remaining height" without
              turning the whole page into a flex column. Ceiling: a very short
              window scrolls sooner. */}
          <div className="max-h-[min(28rem,55vh)] overflow-y-auto">
            {loading ? (
              <div className="flex items-center justify-center py-3 text-text-tertiary">
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              </div>
            ) : error ? (
              <p className="px-4 py-2 text-[length:var(--ui-text-chrome)] text-danger-icon">
                {error}
              </p>
            ) : entries.length === 0 ? (
              <EmptyState message={t("debugFiles.empty")} />
            ) : (
              entries.map((entry) => (
                <FileNode
                  key={`${setupTarget ?? "primary"}:${entry.name}`}
                  agentId={agentId ?? ""}
                  entry={entry}
                  parentPath=""
                  depth={0}
                  selectedPath={selectedPath}
                  onSelect={setSelectedPath}
                  onCollapse={collapseUnder}
                  setupTarget={setupTarget}
                  t={t}
                />
              ))
            )}
          </div>
        </SettingsBlock>
      </SettingsSection>
      <ConfirmDialog
        open={confirmReset}
        title={t("debugFiles.resetTitle")}
        message={t("debugFiles.resetMessage")}
        confirmLabel={t("debugFiles.resetConfirm")}
        destructive
        onConfirm={() => void reset()}
        onCancel={() => setConfirmReset(false)}
      />
    </>
  );
}
