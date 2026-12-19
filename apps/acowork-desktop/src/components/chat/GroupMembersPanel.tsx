/**
 * GroupMembersPanel — the right-hand surface for a project / workflow group
 * chat, mirroring the agent session's `RightPanel` shell (capsule + left
 * resize handle, toggled from a 40px nav rail on its right). The layout
 * follows the WeChat group-info screen: a member grid with a search filter
 * on top and a trailing "+" tile that opens the member manager.
 *
 * Members come from the backing PM container — project (`p-…`) or workflow
 * (`w-…`). Both provision through the same Gateway `project-group` intent,
 * so the session's `project_id` is the container id; the prefix picks which
 * store owns the roster. Adding / removing reuses `MemberManagerDialog` so
 * the chat surface and the PM settings panel never drift.
 */

import { paneGutterClass, paneResizeHandleClass, paneResizeHitClass } from "../layout/layoutGeometry";
import { useEffect, useMemo, useState } from "react";
import { Plus, Search, Trash2 } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { CONTROL_SURFACE_CLASS } from "../../lib/ui-styles";
import { CAPSULE_PANE_CN } from "../common/capsule";
import { ListBox, ExpandableRow } from "../common/list";
import {
  MemberAvatar,
  canGovern,
  canGovernContainer,
  useResolvedMembers,
  withOwner,
  type PmMemberContainer,
  type ResolvedMember,
} from "../../views/pm/pmMembers";
import { MemberManagerDialog } from "../../views/pm/MemberManagerDialog";
import { useProjectGroupStore } from "../../stores/projectGroupStore";
import { GroupChatPromptCard } from "./GroupChatPromptCard";
import { GroupResponderCard } from "./GroupResponderCard";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { useAuthStore } from "../../stores/authStore";
import { UserGroupMembersPanel } from "./UserGroupMembersPanel";
import type { UserAccount } from "../../lib/types";
import { ConfirmDialog } from "../common/ConfirmDialog";
import { showToast } from "../common/ToastProvider";

/** Workflow ids are `w-…`; everything else on this path is a project (`p-…`). */
export function isWorkflowGroupContainerId(id: string | undefined | null): boolean {
  return !!id && id.startsWith("w-");
}

// `withOwner` lives in `pmMembers` (shared with `MemberManagerDialog`, which
// this panel imports — a direct import back would form a cycle). Re-exported
// here so existing callers/tests keep the panel as the entry point.
export { withOwner };

interface GroupMembersPanelProps {
  width: number;
  onResizeStart?: (e: React.MouseEvent) => void;
  /** Rendered inside the hover drawer: the drawer owns the geometry, so the
   *  panel fills it instead of bringing its own gutter and resize handle
   *  (see `RightPanelDrawer.tsx`). */
  overlay?: boolean;
}

/** Dispatcher. A `user_group` is governed by its chat-session participants
 *  (managed through the user-side member routes), so it renders a distinct
 *  surface; a `project_group` — or a session still resolving — keeps the
 *  PM-project member path (its roster is PM-owned and synced server-side).
 *  One hook then branch, so React's hook order stays stable across the two
 *  sub-surfaces. */
export function GroupMembersPanel(props: GroupMembersPanelProps) {
  const group = useProjectGroupStore(
    (s) => s.groups.find((g) => g.session_id === s.activeGroupId) ?? null,
  );
  if (group?.kind === "user_group") {
    return (
      <UserGroupMembersPanel
        group={group}
        width={props.width}
        onResizeStart={props.onResizeStart}
        overlay={props.overlay}
      />
    );
  }
  return <ProjectGroupMembersPanel {...props} />;
}

function ProjectGroupMembersPanel({ width, onResizeStart, overlay = false }: GroupMembersPanelProps) {
  const { t } = useTranslation();
  const group = useProjectGroupStore(
    (s) => s.groups.find((g) => g.session_id === s.activeGroupId) ?? null,
  );
  const projects = usePmProjectStore((s) => s.projects);
  const loadProjects = usePmProjectStore((s) => s.loadProjects);
  const workflows = usePmWorkflowStore((s) => s.workflows);
  const loadWorkflows = usePmWorkflowStore((s) => s.loadWorkflows);
  const self = useAuthStore((s) => s.account);
  const [query, setQuery] = useState("");
  const [managerOpen, setManagerOpen] = useState(false);
  const [membersOpen, setMembersOpen] = useState(true);

  // Session `project_id` is the PM container id — `p-…` project or `w-…`
  // workflow. Both share the Gateway project-group intent.
  const containerId = group?.project_id;
  const isWorkflow = isWorkflowGroupContainerId(containerId);
  // Re-derived from the matching store, so an add / remove inside the dialog
  // flows straight back into the grid.
  const container: PmMemberContainer | null = useMemo(() => {
    if (!containerId) return null;
    if (isWorkflow) {
      return workflows.find((w) => w.id === containerId) ?? null;
    }
    return projects.find((p) => p.id === containerId) ?? null;
  }, [containerId, isWorkflow, projects, workflows]);

  // The chat view doesn't load PM containers on its own — pull the right
  // list so the roster resolves by id. Both loaders cache ~30s and no-op
  // while a fetch is in flight.
  useEffect(() => {
    if (!containerId || container) return;
    if (isWorkflow) void loadWorkflows({ silent: true });
    else void loadProjects({ silent: true });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [containerId, isWorkflow]);

  const members = useResolvedMembers(withOwner(container));
  const filtered = useMemo(() => filterMembers(members, query), [members, query]);
  // Channel owner = container `owner_id ?? created_by` (PM pushes it onto the
  // session). Owner-or-admin only for the prompt card (ADR-098).
  const canSeePrompt = canGovernContainer(container, self);
  // The channel is deletable only once its container is archived (design 27
  // §4.4) — while it lives, PM's `ensure_group` would just re-create it.
  // `group.owner` is the gate: after archive the container leaves the PM
  // list, so `container` is null exactly when the button may appear.
  const deleteGroup = useProjectGroupStore((s) => s.deleteGroup);
  const [deleteOpen, setDeleteOpen] = useState(false);
  const canDelete = canDeleteProjectGroup(group, self);
  // Agent members only: "who answers" cannot be a human (the store refuses a
  // non-agent id too — this just keeps the picker honest).
  const agentCandidates = useMemo(
    () =>
      members
        .filter((m) => m.kind === "agent")
        .map((m) => ({ id: m.instance_id, name: m.displayName ?? m.instance_id.slice(0, 8) })),
    [members],
  );

  return (
    <div
      className={cn("relative flex shrink-0 flex-col", overlay ? "h-full w-full" : paneGutterClass)}
      style={overlay ? undefined : { width }}
    >
      {!overlay && onResizeStart && (
        <div
          className={paneResizeHandleClass}
          onMouseDown={onResizeStart}
        >
          <div className={paneResizeHitClass} />
        </div>
      )}

      <div className={cn(CAPSULE_PANE_CN, "flex-1 bg-right-panel")}>
        {/* Panel header — a generic settings title, matching the agent
            RightPanel tab header and the user-group panel. */}
        <div className="flex min-h-[var(--ui-list-header-h)] shrink-0 items-center border-b border-border-divider px-[var(--tab-px)] text-[length:var(--tab-font-size)] font-medium leading-[var(--tab-line-height)] text-text-tertiary">
          <span className="min-w-0 flex-1 truncate">{t("groupSettings.title")}</span>
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto p-3">
          {/* Members card — the same `ListBox` + `ExpandableRow` grammar as the
              user-group panel and the agent Settings tab. The search filter and
              the WeChat-style member grid live in the collapsible body; the
              roster is PM-owned so the only affordance is the manager "+" tile
              (no inline rename — a project group has no user-service owner). */}
          <ListBox dividers={false}>
            <ExpandableRow
              open={membersOpen}
              onToggle={() => setMembersOpen((v) => !v)}
              title={t("groupMembers.title")}
              ariaLabel={t("groupMembers.title")}
              meta={
                container ? (
                  <span className="shrink-0 rounded-full bg-panel-inset px-1.5 py-0.5 text-10 text-text-tertiary">
                    {members.length}
                  </span>
                ) : undefined
              }
              bodyClassName="rounded-b-md border-t border-border-divider bg-panel-inset px-3 py-3 space-y-3"
            >
              {/* Search filter */}
              <div className={cn(CONTROL_SURFACE_CLASS, "flex items-center gap-2 rounded-md border border-border-outer bg-panel-block px-2")}>
                <Search className="h-3.5 w-3.5 shrink-0 text-text-tertiary" />
                <input
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  placeholder={t("groupMembers.searchPlaceholder")}
                  className="h-8 w-full min-w-0 bg-transparent text-xs text-text outline-none placeholder:text-text-disabled"
                />
              </div>
              {/* Member grid — avatar over name, WeChat-style. The "+" tile
                  trails the members (only once the container resolves, since
                  adding goes through PM). */}
              {!container ? (
                <div className="py-6 text-center text-xs text-text-tertiary">
                  {t("groupMembers.loading")}
                </div>
              ) : (
                /* Fixed-width tiles that wrap: the avatar / name cell never
                   stretches or shrinks with the panel width — instead the
                   number of tiles per row adapts to the available space. A
                   `grid-cols-N` would pin the column count and stretch each
                   track (gaps widen when the panel grows, avatars squash when
                   it shrinks), which is the wrong behaviour here. */
                <div className="flex flex-wrap gap-x-2 gap-y-4">
                  {filtered.map((m) => (
                    <MemberTile key={m.instance_id} member={m} />
                  ))}
                  <button
                    type="button"
                    onClick={() => setManagerOpen(true)}
                    aria-label={t("groupMembers.add")}
                    className="flex w-16 shrink-0 flex-col items-center gap-1"
                  >
                    <span className="flex h-11 w-11 items-center justify-center rounded-full border border-dashed border-border-outer text-text-tertiary transition-colors hover:border-[var(--color-accent)]/50 hover:text-[var(--color-accent)]">
                      <Plus size={18} />
                    </span>
                    <span className="w-full truncate text-center text-10 text-text-secondary">
                      {t("groupMembers.add")}
                    </span>
                  </button>
                </div>
              )}
            </ExpandableRow>
          </ListBox>
          {/* Group chat prompt — its own card (same grammar as the members
              card). Owner-or-admin only (ADR-098): a plain member gets no card
              at all — neither a read of the prompt nor an edit the backend
              would refuse. A project channel's owner is the PM project's. */}
          {canSeePrompt && group?.session_id && (
            <GroupChatPromptCard sessionId={group.session_id} />
          )}
          {/* Default responder (ADR-105) — shown to every participant (the read
              is open to members), writable only for owner-or-admin, which the
              card mirrors from the server's `editable` answer. Candidates are
              this panel's already-resolved agent members: the same list
              `sync_group` publishes as the session's roster. */}
          {group?.session_id && (
            <GroupResponderCard sessionId={group.session_id} candidates={agentCandidates} />
          )}
        </div>

        {/* Destructive action, owner-or-admin only — a project's channel is
            the project's history, so this is the one thing in this panel that
            cannot be undone. Only offered once PM archived the project. */}
        {canDelete && group && (
          <div className="flex shrink-0 items-center border-t border-border-divider p-3">
            <button
              type="button"
              onClick={() => setDeleteOpen(true)}
              className="inline-flex items-center gap-1.5 rounded-md border border-danger-border/70 px-3 py-1.5 text-xs font-medium text-danger-text transition-colors hover:bg-danger-surface"
            >
              <Trash2 className="h-3.5 w-3.5" />
              {t("groupMembers.delete")}
            </button>
          </div>
        )}
      </div>

      {canDelete && group && (
        <ConfirmDialog
          open={deleteOpen}
          title={t("groupMembers.deleteTitle")}
          message={t("groupMembers.deleteConfirm", { name: group.title })}
          confirmLabel={t("common.delete")}
          destructive
          onConfirm={() => {
            setDeleteOpen(false);
            void deleteGroup(group.session_id)
              .then(() => showToast({ type: "success", message: t("groupMembers.deleteSaved") }))
              .catch((e: unknown) =>
                showToast({
                  type: "error",
                  message: e instanceof Error ? e.message : String(e),
                }),
              );
          }}
          onCancel={() => setDeleteOpen(false)}
        />
      )}

      {managerOpen && container && (
        <MemberManagerDialog
          kind={isWorkflow ? "workflow" : "project"}
          container={container}
          onClose={() => setManagerOpen(false)}
        />
      )}
    </div>
  );
}

/** Whether the project-channel delete button may render.
 *
 * Two conditions, both server-owned facts mirrored here only so the button is
 * not offered for a request the backend would refuse: PM archived the project
 * (`project_deleted_at` — while it lives, `ensure_group` would just re-create
 * the channel), and the caller governs the group (ADR-098; a project channel's
 * `owner` is the project's owner, pushed by PM). Pure, so the rule is testable
 * without the store graph.
 */
export function canDeleteProjectGroup(
  group: { owner?: string; project_deleted_at?: number } | null | undefined,
  self: UserAccount | null,
): boolean {
  return !!group?.project_deleted_at && canGovern(group.owner, self);
}

function MemberTile({ member }: { member: ResolvedMember }) {
  const name = member.displayName ?? member.instance_id;
  return (
    <div className="flex w-16 shrink-0 flex-col items-center gap-1" title={name}>
      <MemberAvatar member={member} size={44} />
      <span className="w-full truncate text-center text-10 text-text-secondary">{name}</span>
    </div>
  );
}

/** Case-insensitive member filter for the search box. Matches the resolved
 *  display name, falling back to the raw id for unresolved members (an
 *  uninstalled agent / removed account still stays findable by its id).
 *  Exported as a pure function so the search behaviour is unit-testable
 *  without spinning up the panel's store graph. */
export function filterMembers(
  members: ReadonlyArray<ResolvedMember>,
  query: string,
): ResolvedMember[] {
  const q = query.trim().toLowerCase();
  if (!q) return [...members];
  return members.filter((m) =>
    (m.displayName ?? m.instance_id).toLowerCase().includes(q),
  );
}
