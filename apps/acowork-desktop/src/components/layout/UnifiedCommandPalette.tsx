/**
 * clean-style unified Search / Create palette (prototype `#palette`).
 *
 * Search: bots / groups / projects / apps + section jumps.
 * Create (+): new bot / install bot / group / project / workflow / doc library / apps.
 */

import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import {
  AppWindow,
  FileText,
  FolderKanban,
  GitMerge,
  ListTodo,
  MessageSquare,
  PackagePlus,
  Plus,
  Search,
  Server,
  Smartphone,
  Sparkles,
  Users,
  Workflow,
} from "lucide-react";
import { cn } from "../../lib/utils";
import { DIALOG_PALETTE_SHEET_CLASS } from "../../lib/dialogChrome";
import type { NavView, PaletteMode } from "../../lib/types";
import { useTranslation } from "../../i18n/useTranslation";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import { AgentAvatar } from "../common/AgentAvatar";
import { UserAvatar } from "../common/UserAvatar";
import { ProjectAvatar } from "../common/ProjectAvatar";
import { GroupAvatarStack } from "../chat/GroupAvatarStack";
import { RemoteArtwork } from "../common/RemoteArtwork";
import { useAgentStore } from "../../stores/agentStore";
import { useProjectGroupStore } from "../../stores/projectGroupStore";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmTaskDetailStore } from "../../stores/pm/taskDetailStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { readCachedInstalledApps, type AppDto } from "../../lib/apps-api";
import { galleryIconMap, readCachedGalleryIndex } from "../../lib/appGallery";
import { hostedAppIconSrc, hostedAppLetter } from "../../lib/hostedNavApps";
import { fetchDirectory } from "../../lib/auth-api";
import { getGatewayUrl } from "../../lib/config";
import { useAuthStore } from "../../stores/authStore";
import type { DirectoryUser } from "../../lib/types";
import { resolveAppById } from "../../lib/ensureAppUi";
import { openApp } from "../apps/openApp";

export type { PaletteMode };

interface UnifiedCommandPaletteProps {
  open: boolean;
  mode: PaletteMode;
  onClose: () => void;
  onNavigate: (view: NavView) => void;
  onCreateAgent?: () => void;
  /** ADR-135 D11: open merge-specialists dialog. */
  onMergeSubagents?: () => void;
  onInstallAgent?: () => void;
  onCreateGroup?: () => void;
  onCreateLibrary?: () => void;
  /** Open the App Gallery install dialog (do not navigate to Apps home). */
  onBrowseGallery?: () => void;
  /** Start / enroll a local Node on this machine (ADR-087). */
  onCreateLocalNode?: () => void;
  /** Open the remote-node enroll QR / link flow. */
  onEnrollRemoteNode?: () => void;
  /** Admin (or open registration) create-account modal — ADR-076. */
  onCreateAccount?: () => void;
  onPickAgent?: (agentId: string) => void;
  onPickGroup?: (sessionId: string) => void;
  /** Open straight at the project-picker step, and hand the picked project to
   *  the caller's own task dialog instead of navigating to the Projects view.
   *  The Tasks panel's `+` is the one entry that already knows it is "new
   *  task" — only the project is open. */
  startPickingProject?: boolean;
}

interface PaletteItem {
  id: string;
  title: string;
  subtitle?: string;
  icon: ReactNode;
  /**
   * The icon IS the entity's own avatar (32px, brings its own shape: circle
   * for a face, rounded square for a group / project) — no grey chip behind
   * it. The chip only exists to frame a 16px line glyph in a 32px slot.
   */
  bareIcon?: boolean;
  run: () => void;
  /** Hidden in search mode (prototype `.create-only`). */
  createOnly?: boolean;
  /** Hidden in create mode — entity hits / section jumps. */
  searchOnly?: boolean;
}

function matchQuery(q: string, ...parts: Array<string | undefined | null>): boolean {
  if (!q) return true;
  const hay = parts.filter(Boolean).join(" ").toLowerCase();
  return hay.includes(q);
}

export function UnifiedCommandPalette({
  open,
  mode,
  onClose,
  onNavigate,
  onCreateAgent,
  onMergeSubagents,
  onInstallAgent,
  onCreateGroup,
  onCreateLibrary,
  onBrowseGallery,
  onCreateLocalNode,
  onEnrollRemoteNode,
  onCreateAccount,
  onPickAgent,
  onPickGroup,
  startPickingProject,
}: UnifiedCommandPaletteProps) {
  const { t } = useTranslation();
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  /** "New task" needs a project first, so the palette becomes a two-step
   *  flow: the action row swaps the list for the project picker instead of
   *  closing. Picking a project opens the task dialog. */
  const [pickingProject, setPickingProject] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);

  const agents = useAgentStore((s) => s.agents);
  const groups = useProjectGroupStore((s) => s.groups);
  const projects = usePmProjectStore((s) => s.projects);
  const selectProject = usePmProjectStore((s) => s.selectProject);
  const openProjectCreate = usePmProjectStore((s) => s.openCreate);
  const openWorkflowCreate = usePmWorkflowStore((s) => s.openCreate);
  const setActivePane = usePmWorkflowStore((s) => s.setActivePane);
  const workflows = usePmWorkflowStore((s) => s.workflows);
  const selfUserId = useAuthStore((s) => s.account?.user_id);
  // People are not in any client store (`/api/users/directory` is the only
  // list), so they are fetched on open. Only the two search-shaped modes
  // want them — the "+" menu has nothing to do with a person.
  const [users, setUsers] = useState<DirectoryUser[]>([]);
  useEffect(() => {
    if (!open || mode === "create") return;
    const token = useAuthStore.getState().accessToken;
    if (!token) {
      setUsers([]);
      return;
    }
    let cancelled = false;
    fetchDirectory(getGatewayUrl(), token)
      .then((list) => {
        if (!cancelled) setUsers(list);
      })
      // A failed directory read must not break the palette: bots and groups
      // still answer the query.
      .catch(() => {
        if (!cancelled) setUsers([]);
      });
    return () => {
      cancelled = true;
    };
  }, [open, mode]);

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setActiveIndex(0);
    setPickingProject(!!startPickingProject);
    const id = requestAnimationFrame(() => inputRef.current?.focus());
    return () => cancelAnimationFrame(id);
  }, [open, mode, startPickingProject]);

  // The project list feeds the "New task" step; a palette opened before the
  // PM views ever mounted would otherwise offer an empty picker.
  useEffect(() => {
    if (!open || mode !== "create") return;
    if (usePmProjectStore.getState().projects.length === 0) {
      void usePmProjectStore.getState().loadProjects();
    }
  }, [open, mode]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        // Escape backs out of the picker one step before closing the
        // palette — the user did not ask to leave, only to undo "New task".
        if (pickingProject) {
          setPickingProject(false);
          setQuery("");
          return;
        }
        onClose();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose, pickingProject]);

  const q = query.trim().toLowerCase();

  const { results, actions } = useMemo(() => {
    const jump = (view: NavView) => {
      onNavigate(view);
      onClose();
    };

    const resultItems: PaletteItem[] = [];
    const actionItems: PaletteItem[] = [
      {
        id: "new-bot",
        title: t("agentList.createAgent"),
        subtitle: t("common.create"),
        icon: <Sparkles className="h-4 w-4" />,
        createOnly: true,
        run: () => {
          onCreateAgent?.();
          onClose();
        },
      },
      {
        id: "install-bot",
        title: t("agentList.installAgent"),
        subtitle: t("common.create"),
        icon: <PackagePlus className="h-4 w-4" />,
        createOnly: true,
        run: () => {
          onInstallAgent?.();
          onClose();
        },
      },
      {
        id: "merge-subagents",
        title: t("mergeSubagents.title"),
        subtitle: t("common.create"),
        icon: <GitMerge className="h-4 w-4" />,
        createOnly: true,
        run: () => {
          onMergeSubagents?.();
          onClose();
        },
      },
      {
        id: "new-group",
        title: t("agentList.newGroup"),
        subtitle: t("common.create"),
        icon: <Users className="h-4 w-4" />,
        createOnly: true,
        run: () => {
          onCreateGroup?.();
          onClose();
        },
      },
      {
        id: "new-project",
        title: t("pm.newProject"),
        subtitle: t("common.create"),
        icon: <FolderKanban className="h-4 w-4" />,
        createOnly: true,
        run: () => {
          // ProjectsView (even with hideSidebar) hosts ProjectCreateDialog;
          // open the flag first, then land on projects so the host mounts.
          setActivePane("projects");
          openProjectCreate();
          jump("projects");
        },
      },
      {
        id: "new-task",
        title: t("pm.newTask"),
        subtitle: t("common.create"),
        icon: <ListTodo className="h-4 w-4" />,
        createOnly: true,
        run: () => {
          // A task lives in a project, so the palette asks which one before
          // handing over to the task dialog. `pickingProject` swaps the list
          // for the picker; the palette stays open for that one step.
          setQuery("");
          setPickingProject(true);
        },
      },
      {
        id: "new-workflow",
        title: t("pm.newWorkflow"),
        subtitle: t("common.create"),
        icon: <Workflow className="h-4 w-4" />,
        createOnly: true,
        run: () => {
          // Same host as new-project: ProjectsView mounts WorkflowCreateDialog.
          setActivePane("workflows");
          openWorkflowCreate();
          jump("projects");
        },
      },
      {
        id: "new-doclib",
        title: t("doc.library.newLibrary"),
        subtitle: t("common.create"),
        icon: <FileText className="h-4 w-4" />,
        createOnly: true,
        run: () => {
          onCreateLibrary?.();
          jump("docs");
        },
      },
      {
        id: "install-app",
        title: t("extensions.browseGallery"),
        subtitle: t("extensions.browseGalleryHint"),
        icon: <AppWindow className="h-4 w-4" />,
        createOnly: true,
        run: () => {
          onBrowseGallery?.();
          onClose();
        },
      },
      {
        id: "start-local-node",
        title: t("agentList.createLocalNode"),
        subtitle: t("agentList.node"),
        icon: <Server className="h-4 w-4" />,
        createOnly: true,
        run: () => {
          onCreateLocalNode?.();
          onClose();
        },
      },
      {
        id: "enroll-remote-node",
        title: t("agentList.enrollRemoteNode"),
        subtitle: t("agentList.node"),
        icon: <Smartphone className="h-4 w-4" />,
        createOnly: true,
        run: () => {
          onEnrollRemoteNode?.();
          onClose();
        },
      },
      {
        id: "create-account",
        title: t("account.createAccount"),
        subtitle: t("common.create"),
        icon: <Plus className="h-4 w-4" />,
        createOnly: true,
        run: () => {
          onCreateAccount?.();
          onClose();
        },
      },
      {
        id: "goto-chat",
        title: t("navBar.chat"),
        subtitle: t("workbench.paletteSectionJump"),
        icon: <MessageSquare className="h-4 w-4" />,
        searchOnly: true,
        run: () => jump("chat"),
      },
      {
        id: "goto-projects",
        title: t("navBar.projects"),
        subtitle: t("workbench.paletteSectionJump"),
        icon: <FolderKanban className="h-4 w-4" />,
        searchOnly: true,
        run: () => jump("projects"),
      },
      {
        id: "goto-docs",
        title: t("navBar.docs"),
        subtitle: t("workbench.paletteSectionJump"),
        icon: <FileText className="h-4 w-4" />,
        searchOnly: true,
        run: () => jump("docs"),
      },
      {
        id: "goto-apps",
        title: t("navBar.extensions"),
        subtitle: t("workbench.paletteSectionJump"),
        icon: <AppWindow className="h-4 w-4" />,
        searchOnly: true,
        run: () => jump("extensions"),
      },
    ];

    // `chat` is the conversation picker behind the Chat section's empty
    // placeholder: bots / groups / people only — no projects, no apps, no
    // actions (those live in the full search palette).
    if (mode !== "create") {
      for (const [id, storage] of Object.entries(agents)) {
        const name = storage.meta.name || id;
        if (!matchQuery(q, name, id)) continue;
        resultItems.push({
          id: `agent:${id}`,
          title: name,
          subtitle: t("workbench.paletteKindBot"),
          icon: (
            <AgentAvatar
              agentId={id}
              displayName={name}
              avatarUrl={storage.meta.avatar}
              version={storage.meta.version}
              builtinAvatarId={storage.meta.builtin_avatar}
              size={32}
            />
          ),
          bareIcon: true,
          searchOnly: true,
          run: () => {
            onPickAgent?.(id);
            onClose();
          },
        });
      }
      for (const g of groups) {
        if (!matchQuery(q, g.title, g.session_id)) continue;
        resultItems.push({
          id: `group:${g.session_id}`,
          title: g.title || g.session_id,
          subtitle: t("workbench.paletteKindGroup"),
          icon: <GroupAvatarStack participants={g.participants} size={32} />,
          bareIcon: true,
          searchOnly: true,
          run: () => {
            onPickGroup?.(g.session_id);
            onClose();
          },
        });
      }
      for (const u of users) {
        if (u.user_id === selfUserId) continue; // self is not a target
        const name = u.display_name || u.username || u.user_id;
        if (!matchQuery(q, name, u.username, u.user_id)) continue;
        resultItems.push({
          id: `user:${u.user_id}`,
          title: name,
          subtitle: t("workbench.paletteKindUser"),
          icon: (
            <UserAvatar
              displayName={name}
              avatarUrl={u.avatar ?? null}
              builtinAvatarId={u.builtin_avatar ?? null}
              size={32}
            />
          ),
          bareIcon: true,
          searchOnly: true,
          run: () => {
            // The same gesture as the sidebar's user row (UserList):
            // `AgentPage` wins the centre pane while an agent is selected,
            // so the selection is cleared first; `openDm` then resolves
            // (idempotently creating) the `user_user` pair and selects it.
            useAgentStore.getState().selectAgent(null);
            void useProjectGroupStore.getState().openDm(u.user_id);
            jump("chat");
          },
        });
      }
      if (mode === "search") {
        for (const p of projects) {
          if (!matchQuery(q, p.title, p.id)) continue;
          resultItems.push({
            id: `project:${p.id}`,
            title: p.title,
            subtitle: t("workbench.paletteKindProject"),
            icon: <ProjectAvatar project={p} size={32} />,
            bareIcon: true,
            searchOnly: true,
            run: () => {
              setActivePane("projects");
              selectProject(p.id);
              jump("projects");
            },
          });
        }
        for (const w of workflows) {
          if (!matchQuery(q, w.title, w.id)) continue;
          resultItems.push({
            id: `workflow:${w.id}`,
            title: w.title,
            subtitle: t("workbench.paletteKindWorkflow"),
            // Same `metadata.icon` the workflow rows in the PM tree draw.
            icon: <ProjectAvatar project={w} scope="workflow" size={32} />,
            bareIcon: true,
            searchOnly: true,
            run: () => {
              setActivePane("workflows");
              usePmWorkflowStore.getState().selectWorkflow(w.id);
              jump("projects");
            },
          });
        }
        // Synchronous catalog reads only: the gallery index the nav rail
        // already fetched sits in the cache (NavBar writes it on every focus).
        const galleryIcons = galleryIconMap(readCachedGalleryIndex());
        for (const app of readCachedInstalledApps() ?? []) {
          if (!matchQuery(q, app.nav_label, app.name, app.id)) continue;
          resultItems.push({
            id: `app:${app.id}`,
            title: app.nav_label || app.name || app.id,
            subtitle: t("workbench.paletteKindApp"),
            icon: <AppTile app={app} galleryIcons={galleryIcons} />,
            bareIcon: true,
            searchOnly: true,
            run: () => {
              void (async () => {
                const full = (await resolveAppById(app.id)) ?? app;
                await openApp(full);
                onClose();
              })();
            },
          });
        }
      }
    }

    const filterAction = (it: PaletteItem) => {
      if (mode === "chat") return false; // picker: results only
      if (mode === "search" && it.createOnly) return false;
      if (mode === "create" && !it.createOnly) return false;
      if (it.id === "new-group" && !onCreateGroup) return false;
      if (it.id === "new-bot" && !onCreateAgent) return false;
      if (it.id === "install-bot" && !onInstallAgent) return false;
      if (it.id === "merge-subagents" && !onMergeSubagents) return false;
      if (it.id === "new-doclib" && !onCreateLibrary) return false;
      if (it.id === "install-app" && !onBrowseGallery) return false;
      if (it.id === "start-local-node" && !onCreateLocalNode) return false;
      if (it.id === "enroll-remote-node" && !onEnrollRemoteNode) return false;
      if (it.id === "create-account" && !onCreateAccount) return false;
      return matchQuery(q, it.title, it.subtitle);
    };

    // Step 2 of "New task": the list becomes the project picker. Same items
    // machinery, so typing filters projects and the arrow keys still work.
    if (pickingProject) {
      const picker: PaletteItem[] = projects
        .filter((p) => matchQuery(q, p.title))
        .map((p) => ({
          id: `new-task-project:${p.id}`,
          title: p.title,
          subtitle: t("workbench.paletteKindProject"),
          icon: <ProjectAvatar project={p} size={32} />,
          bareIcon: true,
          createOnly: true,
          run: () => {
            // Same host as new-project: the task dialog is rendered by
            // ProjectsView, so the flag is set and the view mounts around it.
            usePmTaskDetailStore.getState().openCreate({ projectId: p.id });
            // Opened from a Tasks panel: that panel hosts the task dialog
            // itself, so the palette only gets out of the way — jumping to the
            // Projects view would drag the user off the conversation.
            if (startPickingProject) {
              onClose();
              return;
            }
            setActivePane("projects");
            selectProject(p.id);
            jump("projects");
          },
        }));
      return { results: [], actions: picker };
    }

    return {
      results: resultItems.filter((it) => matchQuery(q, it.title, it.subtitle)),
      actions: actionItems.filter(filterAction),
    };
  }, [
    mode,
    q,
    t,
    pickingProject,
    agents,
    groups,
    users,
    selfUserId,
    projects,
    workflows,
    onNavigate,
    onClose,
    onCreateAgent,
    onMergeSubagents,
    onInstallAgent,
    onCreateGroup,
    onCreateLibrary,
    onBrowseGallery,
    onCreateLocalNode,
    onEnrollRemoteNode,
    onCreateAccount,
    onPickAgent,
    onPickGroup,
    startPickingProject,
    openProjectCreate,
    openWorkflowCreate,
    setActivePane,
    selectProject,
  ]);

  const flat = useMemo(
    () =>
      mode === "create"
        ? actions
        : mode === "chat"
          ? results
          : [...results, ...actions],
    [mode, results, actions],
  );

  useEffect(() => {
    setActiveIndex(0);
  }, [query, mode, flat.length]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setActiveIndex((i) => Math.min(i + 1, Math.max(flat.length - 1, 0)));
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        setActiveIndex((i) => Math.max(i - 1, 0));
      } else if (e.key === "Enter" && flat[activeIndex]) {
        e.preventDefault();
        flat[activeIndex]!.run();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, flat, activeIndex]);

  if (!open) return null;

  const renderItem = (it: PaletteItem, index: number) => (
    <button
      key={it.id}
      type="button"
      data-palette-item={it.id}
      onClick={it.run}
      onMouseEnter={() => setActiveIndex(index)}
      className={cn(
        "flex w-full items-center gap-3 rounded-full px-2.5 py-2.5 text-left text-[length:var(--ui-font-size)] font-medium leading-tight text-text-primary transition-colors",
        index === activeIndex
          ? "bg-[var(--color-accent)]/15 dark:bg-[var(--color-accent)]/20"
          : "hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
      )}
    >
      {it.bareIcon ? (
        <span className="shrink-0">{it.icon}</span>
      ) : (
        <span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-black/[0.06] text-text-secondary dark:bg-white/10">
          {it.icon}
        </span>
      )}
      <span className="min-w-0 flex-1">
        <span className="block truncate">{it.title}</span>
        {it.subtitle ? (
          <span className="mt-0.5 block truncate text-[length:var(--ui-text-size)] font-normal text-text-tertiary">
            {it.subtitle}
          </span>
        ) : null}
      </span>
    </button>
  );

  const placeholderText = pickingProject
    ? t("workbench.palettePickProject")
    : mode === "create"
      ? t("workbench.paletteCreatePlaceholder")
      : mode === "chat"
        ? t("workbench.paletteChatPlaceholder")
        : t("workbench.paletteSearchPlaceholder");

  // Backdrop must NOT carry role="dialog": pill-mode CSS rounds every
  // [role=dialog], which would clip the fullscreen overlay into a
  // half-cut frame with square sheet corners. Mirror SettingsDialog —
  // dimmer is a sibling, the sheet owns the dialog role + radius.
  return createPortal(
    <div className="fixed inset-0 z-[80] flex items-start justify-center px-4 pt-[12vh]">
      <div
        className="absolute inset-0 bg-black/28 backdrop-blur-[2px]"
        onMouseDown={onClose}
      />
      <div
        role="dialog"
        aria-modal="true"
        aria-label={
          mode === "create"
            ? t("agentList.ariaLabelAddAgent")
            : mode === "chat"
              ? t("workbench.paletteChatPlaceholder")
              : t("workbench.paletteSearchPlaceholder")
        }
        data-testid="unified-command-palette"
        data-mode={mode}
        className={cn(
          DIALOG_PALETTE_SHEET_CLASS,
          "flex max-h-[min(600px,86vh)] w-full max-w-[520px] flex-col overflow-hidden",
        )}
      >
        <div className="flex shrink-0 items-center gap-2.5 border-b border-border-divider px-[18px] pb-3 pt-4">
          <Search className="h-[18px] w-[18px] shrink-0 text-text-tertiary" />
          <div className="relative min-w-0 flex-1">
            <input
              ref={inputRef}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={placeholderText}
              className="w-full bg-transparent text-[length:var(--ui-font-size)] leading-snug text-text-primary outline-none placeholder:text-transparent"
            />
            {/* The native placeholder is painted AT the insertion point, so the
                blinking caret runs through its first glyph. It stays in the DOM
                — it is the input's accessible name — but paints transparent;
                the visible copy is this overlay, nudged clear of the caret. */}
            {query === "" && (
              <span
                aria-hidden
                className="pointer-events-none absolute inset-y-0 left-[3px] right-0 flex items-center overflow-hidden whitespace-nowrap text-[length:var(--ui-font-size)] leading-snug text-text-tertiary"
              >
                {placeholderText}
              </span>
            )}
          </div>
        </div>

        {/* maxHeight (not fill=flex): short create lists hug content;
            long search results scroll inside the sheet's max-height. */}
        <OverlayScrollbar maxHeight="min(480px, calc(80vh - 72px))">
          <div className="px-2.5 pb-3 pt-2">
            {mode !== "create" && (
              <>
                {results.length > 0 && (
                  <div className="mb-1">
                    {results.map((it, i) => renderItem(it, i))}
                  </div>
                )}
                {actions.length > 0 && (
                  <>
                    <div className="px-2.5 pb-1.5 pt-2.5 text-[length:var(--ui-text-size)] font-semibold text-text-tertiary">
                      {t("workbench.paletteActions")}
                    </div>
                    {actions.map((it, i) =>
                      renderItem(it, results.length + i),
                    )}
                  </>
                )}
                {flat.length === 0 && (
                  <div className="px-3 py-8 text-center text-xs text-text-tertiary">
                    {t("workbench.paletteEmpty")}
                  </div>
                )}
              </>
            )}

            {mode === "create" && (
              <>
                {actions.length === 0 ? (
                  <div className="px-3 py-8 text-center text-xs text-text-tertiary">
                    {t("workbench.paletteEmpty")}
                  </div>
                ) : (
                  actions.map((it, i) => renderItem(it, i))
                )}
              </>
            )}
          </div>
        </OverlayScrollbar>
      </div>
    </div>,
    document.body,
  );
}

/**
 * An installed app's own artwork, in the same 32px tile the apps tree uses.
 *
 * ponytail: resolves the catalog URL only (an absolute `nav_icon` / `icon`,
 * else the gallery index). The host package's local data URL — what
 * `AppsTreeLeaves` adds — needs an async fetch per app, so a cold start with
 * no catalog cache paints the letter tile instead. Upgrade path: lift that
 * fetch into one shared `useAppIcons(ids)` hook and call it here.
 */
function AppTile({
  app,
  galleryIcons,
}: {
  app: AppDto;
  galleryIcons: Record<string, string>;
}) {
  const src = hostedAppIconSrc(app, galleryIcons);
  return (
    <span className="flex h-8 w-8 shrink-0 items-center justify-center overflow-hidden rounded-md bg-black/[0.06] text-11 font-semibold text-text-tertiary dark:bg-white/10">
      {src ? (
        <RemoteArtwork
          src={src}
          className="h-full w-full object-cover"
          fallback={<span>{hostedAppLetter(app)}</span>}
        />
      ) : (
        <span>{hostedAppLetter(app)}</span>
      )}
    </span>
  );
}
