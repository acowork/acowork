/**
 * Sidebar "Users" folding group (ADR-076 §决策 5 / 6 / 7).
 *
 * Rendered below the agent list in [AgentList.tsx](../agent-list/AgentList.tsx).
 * Only appears with a live session (ADR-114: the account system is
 * always present, so there is no mode in which the group is hidden).
 *
 * Selection semantics:
 * - Single click (any role): opens / focuses the 1:1 DM session with that
 *   peer via `useProjectGroupStore.openDm`, which resolves (idempotently
 *   creating) the `user_user` pair through `GET /default?kind=user_user` and
 *   sets `activeGroupId`. The middle panel renders
 *   [GroupChatPanel](../chat/GroupChatPanel.tsx) — a DM is the smallest group
 *   (two people), so it shares the group surface, pipeline, and history search.
 * - Admin right-click: opens the management menu (reset password / role /
 *   disable / view-as-user). "View as user" is the new home for the
 *   `viewAsUserId` toggle that previously lived on single-click; moving it
 *   keeps the row click a uniform "open conversation" gesture.
 *
 * Row visuals mirror `AgentList`'s agent row (h-14, avatar 40, two-line
 * `display_name / last_message_preview`, accent active state) so the two
 * groups feel like one list.
 */

import { useCallback, useEffect, useState, type MouseEvent, forwardRef, useImperativeHandle } from "react";
import { listen } from "@tauri-apps/api/event";
import { ChevronRight, Eye, KeyRound, MessageSquare, ShieldCheck, ShieldOff, Users, UserX, X } from "lucide-react";
import { useAuthStore } from "../../stores/authStore";
import { useProjectGroupStore, dmPeerOf } from "../../stores/projectGroupStore";
import { useAgentStore } from "../../stores/agentStore";
import { useChatStore } from "../../stores/chatStore";
import { useLayoutStore } from "../../stores/layoutStore";
import { useTranslation } from "../../i18n/useTranslation";
import { getGatewayUrl } from "../../lib/config";
import { log } from "../../lib/logger";
import {
  AuthApiError,
  disableAccount,
  fetchAccounts,
  fetchDirectory,
  resetPassword,
  setRole,
  type CreateAccountResult,
} from "../../lib/auth-api";
import type { DirectoryUser, UserAccount } from "../../lib/types";
import { cn } from "../../lib/utils";
import {
  listRowHover,
  AVATAR_CSS,
  sidebarRowCn,
  sidebarRowSelectedCn,
  sidebarRowTitleCn,
  TREE_LABEL_CN,
} from "../../lib/ui-styles";
import { COUNT_BADGE_PLAIN_CN } from "../common/sidebarCountBadge";
import {
  SIDE_GUIDE_BANNER,
  SIDE_GUIDE_ROW_SUB,
  SIDE_GUIDE_ROW_SUB_PAD_CN,
  TREE_GUIDE_NEST_SUB_CN,
  TreeGuideBranch,
} from "../common/treeGuide";
import {
  SIDEBAR_GROUP_BANNER_CN,
  SIDEBAR_GROUP_HEADER_BTN_CN,
  SIDEBAR_GROUP_HEADER_ICON_CN,
  TREE_NEST_CN,
} from "../common/sidebarGroupBanner";
import { UserAvatar } from "../common/UserAvatar";
import { ConfirmDialog } from "../common/ConfirmDialog";
import {
  ContextMenu,
  useContextMenu,
  type ContextMenuItem,
} from "../common/ContextMenu";
import { CreateAccountModal } from "../account/CreateAccountModal";
import { InviteTokenModal } from "../account/InviteTokenModal";
import { partitionAccounts } from "./partitionAccounts";

export type UserListHandle = {
  /** Open the Create-Account modal (invoked from the agent-list sidebar "+"). */
  openCreate: () => void;
};

export const UserList = forwardRef<UserListHandle>(function UserList(_props, ref) {
  const { t } = useTranslation();
  const status = useAuthStore((s) => s.status);
  const self = useAuthStore((s) => s.account);
  const accessToken = useAuthStore((s) => s.accessToken);
  const viewAsUserId = useAuthStore((s) => s.viewAsUserId);
  const registrationOpen = useAuthStore((s) => s.registrationOpen);

  // The agent-list sidebar "+" owns the single create-menu entry point.
  // It calls into here via the imperative ref opened at the bottom of the
  // file (`UserListHandle.openCreate`) so the modal + invite flow stays
  // colocated with the rest of the user state.
  // ADR-076 §决策 7 banner. Default = collapsed — Chat L1 opens without
  // dumping every L2 band (nodes / groups / users) at once.
  const [collapsed, setCollapsed] = useState(true);
  const [accounts, setAccounts] = useState<UserAccount[]>([]);
  const [loadFailed, setLoadFailed] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  const [invite, setInvite] = useState<{ token: string; username?: string } | null>(null);
  const [disableTarget, setDisableTarget] = useState<UserAccount | null>(null);

  const menu = useContextMenu<UserAccount>();

  const loggedIn = status === "logged_in";
  const isAdmin = self?.role === "admin";
  // §决策 6: a non-admin may create accounts only while self-registration is
  // open (the Gateway hardcodes the created role to `user`). Admins always may.
  const canInvite = isAdmin || registrationOpen;

  // Sidebar "+" → "Create account" → forward into this modal. Same
  // `canInvite` gate as the (removed) banner button so non-admins with
  // closed registration can't bypass it via the agent-list menu.
  useImperativeHandle(
    ref,
    () => ({
      openCreate: () => {
        if (canInvite) setCreateOpen(true);
      },
    }),
    [canInvite],
  );

  const refetch = useCallback(async () => {
    if (!isAdmin) {
      // Non-admin: the full `/api/users` list is admin-only, but the
      // `/api/users/directory` endpoint exposes just enough (id / username /
      // display_name / avatar pair) for the contact picker so they can
      // start a 1:1 chat (ADR-076 §决策 8). Without this a non-admin's
      // sidebar shows only themselves and the inbox is unreachable.
      //
      // ponytail: directory entries are projected into the `UserAccount`
      // shape with `role: 'user'` and empty profile fields so the row +
      // `partitionAccounts` rendering path is shared with admin. The lie is
      // harmless — non-admin viewers never show the admin badge (gated by
      // `isAdmin` in the row), and admin viewers keep using `fetchAccounts`
      // for the real role. The avatar fields ARE carried through, so a
      // non-admin's sidebar draws the same faces the inbox does.
      const token = useAuthStore.getState().accessToken ?? "";
      try {
        const dir = await fetchDirectory(getGatewayUrl(), token);
        setAccounts(dir.map(directoryRow));
        setLoadFailed(false);
      } catch {
        setLoadFailed(true);
      }
      return;
    }
    const token = useAuthStore.getState().accessToken;
    try {
      setAccounts(await fetchAccounts(getGatewayUrl(), token ?? ""));
      setLoadFailed(false);
    } catch {
      setLoadFailed(true);
    }
  }, [isAdmin]);

  useEffect(() => {
    if (!loggedIn) return;
    void refetch();
  }, [loggedIn, self, accessToken, refetch]);

  // ── Realtime account refresh (ADR-084 §决策 4b) ──
  //
  // The user service publishes `acowork/user/profiles/changed` after
  // *every* account/profile mutation, avatar writes included; the Tauri
  // side re-emits it as `user-profiles-changed` (see
  // `src-tauri/src/commands/chat_mqtt.rs`). Without this, a user who
  // changed their avatar kept seeing the old one in the sidebar until a
  // remount — the row data is a one-shot fetch with no other trigger.
  //
  // The signal is non-retained, so anything that changed while the
  // Desktop was disconnected never reaches us; the MQTT connect edge
  // bumps `inventoryVersion` for exactly this catch-up on the agent
  // sidebar, and we read the same counter here. The initial `0` is
  // skipped because the mount fetch above already ran.
  const inventoryVersion = useChatStore((s) => s.inventoryVersion);
  useEffect(() => {
    if (!loggedIn || inventoryVersion === 0) return;
    void refetch();
  }, [loggedIn, inventoryVersion, refetch]);

  useEffect(() => {
    if (!loggedIn) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    void listen("user-profiles-changed", () => {
      if (disposed) return;
      void refetch();
    })
      .then((fn) => {
        // The component can unmount before `listen` resolves; releasing
        // the subscription then is the whole reason for this dance.
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch((err) => {
        log.warn("[UserList] failed to listen for user-profiles-changed:", err);
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [loggedIn, refetch]);

  if (!loggedIn) return null;

  const rows = partitionAccounts(accounts)[0]?.accounts ?? [];
  const viewingName =
    viewAsUserId != null
      ? rows.find((a) => a.user_id === viewAsUserId)?.display_name ?? viewAsUserId
      : null;

  // Single-click gesture: open / focus the 1:1 DM with this peer.
  const openThread = (account: UserAccount) => {
    // Clear the active agent selection: AppLayout renders <AgentPage /> when
    // `selectedAgentId` is set and falls through to <GroupChatPanel /> only
    // when it is null. Without this clear, opening a DM while an agent is
    // selected would set `activeGroupId` underneath the unchanged AgentPage —
    // the user sees "nothing happens" even though the store did the work.
    useAgentStore.getState().selectAgent(null);
    // Chat L1 stays expanded while Docs/Apps is foreground, so a DM click
    // must also route the center pane back to chat (same rule as bot/group).
    useLayoutStore.getState().requestNavView("chat");
    void useProjectGroupStore.getState().openDm(account.user_id);
  };

  // Admin-only: toggle the "view sessions as this user" lens.
  const toggleViewAs = (userId: string) => {
    const next = userId === viewAsUserId || userId === self?.user_id ? null : userId;
    useAuthStore.getState().setViewAsUserId(next);
  };

  const run = async (fn: () => Promise<unknown>) => {
    try {
      await fn();
    } catch (err) {
      setActionError(err instanceof AuthApiError ? err.message : String(err));
    }
  };

  const menuItems = (account: UserAccount): ContextMenuItem<UserAccount>[] => {
    const isSelf = account.user_id === self?.user_id;
    const items: ContextMenuItem<UserAccount>[] = [];
    if (isAdmin && !isSelf) {
      items.push({
        key: "view-as",
        icon: <Eye size={14} />,
        label: t("userList.viewAsUser"),
        onClick: () => toggleViewAs(account.user_id),
      });
    }
    if (!isSelf) {
      items.push({
        key: "message",
        icon: <MessageSquare size={14} />,
        label: t("messages.openChat"),
        onClick: () => openThread(account),
      });
    }
    // Non-admin viewers only get the "message" action above. The four
    // account-management items below are admin-only endpoints and would 403
    // for a non-admin caller (backend `require_admin` guards).
    if (!isAdmin) return items;
    items.push(
      {
        key: "reset-password",
        icon: <KeyRound size={14} />,
        label: t("account.resetPassword"),
        onClick: () =>
          run(async () => {
            const token = useAuthStore.getState().accessToken ?? "";
            const inviteToken = await resetPassword(getGatewayUrl(), token, account.user_id);
            setInvite({ token: inviteToken, username: account.display_name });
          }),
      },
      account.role === "user"
        ? {
            key: "promote",
            icon: <ShieldCheck size={14} />,
            label: t("account.makeAdmin"),
            onClick: () =>
              run(async () => {
                const token = useAuthStore.getState().accessToken ?? "";
                await setRole(getGatewayUrl(), token, account.user_id, "admin");
              }),
          }
        : {
            key: "demote",
            icon: <ShieldOff size={14} />,
            label: t("account.makeUser"),
            // Demoting yourself can strand the deployment without an admin.
            disabled: isSelf,
            onClick: () =>
              run(async () => {
                const token = useAuthStore.getState().accessToken ?? "";
                await setRole(getGatewayUrl(), token, account.user_id, "user");
              }),
          },
    );
    if (!isSelf) {
      items.push({
        key: "disable",
        icon: <UserX size={14} />,
        label: t("account.disableAccount"),
        variant: "danger",
        dividerBefore: true,
        onClick: () => setDisableTarget(account),
      });
    }
    return items;
  };

  return (
    <div data-testid="user-list">
      {/* L2 header — transparent, same geometry as Chat node / group bands. */}
      <div className={cn("relative", SIDEBAR_GROUP_BANNER_CN)}>
        <TreeGuideBranch {...SIDE_GUIDE_BANNER} />
        <button
          type="button"
          onClick={() => setCollapsed((c) => !c)}
          aria-expanded={!collapsed}
          aria-label={t("userList.title")}
          data-testid="user-group-header"
          className={SIDEBAR_GROUP_HEADER_BTN_CN}
        >
          <span className={SIDEBAR_GROUP_HEADER_ICON_CN}>
            <Users className="h-3.5 w-3.5 shrink-0" aria-hidden />
          </span>
          <span className={TREE_LABEL_CN}>{t("userList.title")}</span>
          <ChevronRight
            className={cn(
              "h-3 w-3 shrink-0 text-text-tertiary transition-transform duration-150",
              !collapsed && "rotate-90",
            )}
          />
          <span className={cn("ml-auto leading-none", COUNT_BADGE_PLAIN_CN)}>{rows.length}</span>
        </button>
      </div>

      {!collapsed && (
        <div className={cn(TREE_NEST_CN, TREE_GUIDE_NEST_SUB_CN)}>
          {viewingName && (
            <div className="flex items-center gap-1 px-2 py-1 text-10 text-text-tertiary">
              <span className="truncate">{t("userList.viewingAs", { name: viewingName })}</span>
              <button
                type="button"
                onClick={() => toggleViewAs(viewAsUserId!)}
                aria-label={t("userList.clearView")}
                title={t("userList.clearView")}
                className="ml-auto rounded p-0.5 hover:bg-[var(--color-accent)]/10"
              >
                <X className="h-3 w-3" />
              </button>
            </div>
          )}

          {actionError && (
            <div role="alert" className="px-2 py-1 text-10 text-danger-icon">
              {actionError}
            </div>
          )}

          {rows.map((account) => (
            <UserRow
              key={account.user_id}
              account={account}
              isAdmin={isAdmin}
              isSelf={account.user_id === self?.user_id}
              onOpen={() => openThread(account)}
              onContextMenu={(e) => menu.openAt(e, account)}
            />
          ))}

          {rows.length === 0 && (
            <div className="px-2 py-2 text-11 text-text-tertiary">
              {loadFailed ? t("userList.loadFailed") : t("userList.empty")}
            </div>
          )}
        </div>
      )}

      {isAdmin && (
        <ContextMenu
          isOpen={menu.isOpen}
          menuProps={menu.menuProps}
          payload={menu.payload}
          selectionAtOpen={menu.selectionAtOpen}
          onClose={menu.close}
          items={menu.payload ? menuItems(menu.payload) : []}
        />
      )}

      <CreateAccountModal
        open={createOpen}
        onClose={() => setCreateOpen(false)}
        onCreated={(result: CreateAccountResult) => {
          if (result.invite_token) {
            setInvite({ token: result.invite_token, username: result.account.display_name });
          }
          // The new account isn't in the local snapshot yet — refetch so the
          // sidebar row appears immediately instead of waiting for a tab
          // switch to remount <UserList /> and re-fire the load effect.
          void refetch();
        }}
      />

      <InviteTokenModal
        open={invite !== null}
        token={invite?.token ?? ""}
        username={invite?.username}
        onClose={() => setInvite(null)}
      />

      <ConfirmDialog
        open={disableTarget !== null}
        title={t("account.disableTitle")}
        message={t("account.disableConfirm", { name: disableTarget?.display_name ?? "" })}
        confirmLabel={t("account.disableAccount")}
        destructive
        onConfirm={() => {
          const target = disableTarget;
          setDisableTarget(null);
          if (target) {
            void run(async () => {
              const token = useAuthStore.getState().accessToken ?? "";
              await disableAccount(getGatewayUrl(), token, target.user_id);
            });
          }
        }}
        onCancel={() => setDisableTarget(null)}
      />
    </div>
  );
});

/** Project a non-admin directory entry into the `UserAccount` shape so the
 *  row + `partitionAccounts` rendering path stays shared with admin. See the
 *  `ponytail:` comment in the loading effect for why the empty fields /
 *  `role: 'user'` are acceptable here. */
function directoryRow(d: DirectoryUser): UserAccount {
  return {
    user_id: d.user_id,
    username: d.username,
    display_name: d.display_name,
    role: "user",
    language: "",
    timezone: "",
    // The whole point of the avatar fix: these used to be dropped here,
    // so a non-admin's list fell through `UserAvatar` to a derived
    // placeholder icon for every peer while the inbox (reading
    // `ChatSummary.peer_avatar`) showed the real one. A cleared field
    // arrives as `null` and becomes `undefined` here to match
    // `UserAccount`; the row normalises back with `?? null`.
    avatar: d.avatar ?? undefined,
    builtin_avatar: d.builtin_avatar ?? undefined,
    created_at: "",
    updated_at: "",
  };
}

/** Single sidebar row, mirroring [AgentList.tsx](../agent-list/AgentList.tsx)
 *  agent row visuals: h-14, 40px avatar, two-line layout, accent active state.
 *  Selects through `useUserChatStore.activePeerId` rather than `viewAsUserId`
 *  so the inbox thread and the view-as-user lens are independent.
 */
function UserRow({
  account,
  isAdmin,
  isSelf,
  onOpen,
  onContextMenu,
}: {
  account: UserAccount;
  isAdmin: boolean;
  isSelf: boolean;
  onOpen: () => void;
  onContextMenu: (e: MouseEvent) => void;
}) {
  const { t } = useTranslation();
  const me = useAuthStore((s) => s.account?.user_id);
  const activeGroupId = useProjectGroupStore((s) => s.activeGroupId);
  // This peer's DM session, located by peer id (the participant that is not
  // `me`). Carries the unread badge + preview line the old inbox read from
  // `userChatStore.chats` — now it comes straight off the `user_user` chat
  // session, so the sidebar row and the middle pane share one source of truth.
  const dm = useProjectGroupStore((s) =>
    s.dms.find((d) => dmPeerOf(d, me ?? "") === account.user_id),
  );
  const active = dm != null && dm.session_id === activeGroupId;
  const unread = (me ? dm?.unread?.[me] : 0) ?? 0;
  // Operator-precedence trap: written as one expression below, this reads as
  //   (preview ?? roleAdmin-flag) ? "admin" : "user"
  // — i.e. ANY non-empty preview string (truthy) flips every row to
  // "管理员", and only the no-chat fallback uses the role. The fix is to
  // parenthesise the role-based default so it only applies when `??` falls
  // through (null / undefined preview), the way the surrounding code reads.
  const preview =
    dm?.last_message_preview ??
    (account.role === "admin" ? t("userList.roleAdmin") : t("userList.roleUser"));

  return (
    <div
      role={isSelf ? undefined : "button"}
      onClick={isSelf ? undefined : onOpen}
      onContextMenu={isSelf ? undefined : onContextMenu}
      data-testid={`user-row-${account.user_id}`}
      title={account.display_name}
      className={cn(
        // Same entity-row geometry as the agent rows beside it — one list
        // language, pinned by `sidebarRowDensity.test.ts`.
        sidebarRowCn,
        SIDE_GUIDE_ROW_SUB_PAD_CN,
        !isSelf && `cursor-pointer ${listRowHover}`,
        active && sidebarRowSelectedCn,
      )}
    >
      <TreeGuideBranch {...SIDE_GUIDE_ROW_SUB} />
      {/* Unread lives on the avatar's top-right corner, in red — the position
          every IM trains people to look at, and the same corner the agent rows
          use for their working dot ([AgentList.tsx](../agent-list/AgentList.tsx)),
          which is what makes the two groups read as one inbox. It is a count
          because the server reports it; the agent dot is a bare green signal
          for the same corner.
          It is deliberately NOT the global accent: accent is this app's
          "selected" colour, so an accent bubble said "you are here" about a
          thread the user has not read. Borderless, like the agent rows' corner
          dot — a ring on a small badge reads as a smudge on the accent fill. */}
      <div className="relative shrink-0">
        <UserAvatar
          displayName={account.display_name}
          avatarUrl={account.avatar ?? null}
          builtinAvatarId={account.builtin_avatar ?? null}
          size={AVATAR_CSS}
        />
        {unread > 0 && (
          <span
            className={cn(
              // Height == line-height: the bubble is borderless (the agent
              // rows' corner dot is too), so any gap would sit off-centre.
              "absolute -right-1 -top-1 h-[17px] min-w-[17px] rounded-full px-1 text-center text-10 font-medium leading-[17px]",
              "bg-[var(--color-destructive)] text-white",
            )}
          >
            {unread > 99 ? "99+" : unread}
          </span>
        )}
      </div>

      <div className="min-w-0 flex-1 overflow-hidden">
        <div className="flex items-center justify-between gap-2">
          {/* `text-xs`, not an inline `var(--ui-font-size)`: matches the
              agent list row name and every other sidebar list, all of which
              inherit `text-xs` from the pane container. */}
          <span
            className={cn(
              sidebarRowTitleCn,
              "text-text",
            )}
          >
            {account.display_name}
          </span>
        </div>
        <div className="flex items-center gap-1.5">
          <span
            className={cn(
              "truncate text-11",
              "text-text-tertiary",
            )}
          >
            {preview}
          </span>
          {isAdmin && account.role === "admin" && (
            <span
              className={cn(
                "shrink-0 rounded px-1 text-9 font-medium uppercase tracking-wide",
                "bg-nav-item-hover text-text-tertiary",
              )}
            >
              {t("userList.roleAdmin")}
            </span>
          )}
        </div>
      </div>
    </div>
  );
}