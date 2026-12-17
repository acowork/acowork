import { useState, useEffect, useRef, useCallback } from "react";
import { Trash2 } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { DIALOG_BACKDROP_CLASS, DIALOG_BODY_MAX_CLASS } from "../../lib/dialogChrome";
import { listRowHover } from "../../lib/ui-styles";
import { getGatewayUrl } from "../../lib/config";
import { useAuthStore } from "../../stores/authStore";
import { useEscapeClose } from "../../hooks/useEscapeClose";
import { fetchAccounts, fetchDirectory } from "../../lib/auth-api";
import type { DirectoryUser } from "../../lib/types";
import {
  fetchAgentPermissions,
  fetchNodePermissions,
  patchAgentVisibility,
  patchAgentGuests,
  patchNodeVisibility,
  patchNodeGuests,
  patchAgentOwner,
  patchAgentAutostart,
  patchNodeOwner,
  patchNodeName,
  deleteNode,
  type ResourcePermissions,
} from "../../lib/gateway-api";
import { useAgentStore } from "../../stores/agentStore";
import { nodePlatformSummary } from "../nodes/nodePlatform";
import { useNodeTopologyRefresh } from "../nodes/useNodeTopologyRefresh";
import { ConfirmDialog } from "../common/ConfirmDialog";
import { ErrorBox } from "../common/ErrorBox";
import { StyledInput } from "../common/StyledInput";
import { Switch } from "../common/Switch";
import { Dropdown } from "../common/Dropdown";
import { UpdateApplyButton, UpdateBadge } from "../common/UpdateControls";
import { nodeUpdateAvailable, updateTarget, useUpdatesStore } from "../../stores/updatesStore";
import { useGatewayStore } from "../../stores/gatewayStore";

/** What the dialog edits: an agent instance or a node. */
export interface PermissionTarget {
  kind: "agent" | "node";
  /** Canonical instance key / node id (ADR-073 — never a package id). */
  id: string;
  /** Display name for the dialog header. */
  name: string;
  /**
   * Nodes only: whether the node is currently online. The Gateway refuses
   * to delete an online node (409), so the entry is only offered when this
   * is explicitly `false` — `undefined` means the caller did not say, and
   * offering a delete that is certain to be refused is worse than offering
   * nothing.
   */
  online?: boolean;
  /**
   * Nodes only: the caller's `can_manage` bit from `/api/nodes`. Deletion
   * is a MANAGE op, not an attribution one, so it must not borrow
   * `can_attribute` (a guest with a manage grant can delete; an owner
   * without one could not). Absent = a pre-ADR-087 Gateway, which the
   * sidebar already treats as manageable.
   */
  canManage?: boolean;
}

interface PermissionDialogProps {
  open: boolean;
  target: PermissionTarget | null;
  onClose: () => void;
  /**
   * ADR-075 D4: called after a node display-name rename succeeds, so
   * the caller can refresh its node list. The Gateway's own view
   * converges when the node republishes its info snapshot; without a
   * callback the sidebar would keep rendering the old name until the
   * next poll. Ignored for agents (no rename).
   */
  onRenamedNode?: (nodeId: string, nodeName: string) => void;
  /**
   * Called after a node delete succeeds so the caller drops the group from
   * its list. Without it the sidebar keeps rendering a node the Gateway has
   * already forgotten, until the next topology refresh.
   */
  onNodeDeleted?: (nodeId: string) => void;
  /**
   * Render the form without the modal chrome, for the Setup panel's
   * Permissions card.
   *
   * Same component on purpose: the card is required to show exactly what the
   * dialog shows, and two copies of this form drift the moment one of them
   * gains a field. `inline` only swaps the shell — no backdrop, no header
   * (the card's `ExpandableRow` is the header), no Cancel (a card cannot be
   * dismissed; Save is the only commit path either way).
   */
  inline?: boolean;
}

/**
 * ADR-075 D2 slug rules, mirrored client-side so the Save button
 * disables on an impossible name instead of round-tripping to a 400.
 * The Gateway and the node both re-validate — this is a convenience,
 * not the security boundary.
 */
export function isValidNodeName(name: string): boolean {
  if (name.length < 2 || name.length > 32 || name === "local") return false;
  if (!/^[a-z0-9]([a-z0-9-]*[a-z0-9])?$/.test(name)) return false;
  return !name.includes("--");
}

/**
 * ADR-087 permissions dialog — owner / guests / visibility editor for a
 * single agent or node. Rendered in the app-wide dialog chrome (backdrop +
 * max-w-md card).
 *
 * Gating contract (mirrors the Gateway middleware):
 * - The entry points that open this dialog are hidden unless the list
 *   payload said `can_manage` — this component assumes a manageable caller.
 * - `can_attribute` (owner ∨ admin ∨ local) decides whether the form is
 *   editable; a manage-guest sees the same data read-only (D9 R1).
 * - Owner assignment is **admin-only** (`PATCH .../owner` is the Admin
 *   tier, ADR-087 D7: transfer is an authorization change, so the owner
 *   may share but never hand over mastership). Only the signed-in admin
 *   therefore gets the picker; an owner sees the same row as read-only
 *   text, which is what it always was.
 */
export function PermissionDialog({
  open,
  target,
  onClose,
  onRenamedNode,
  onNodeDeleted,
  inline = false,
}: PermissionDialogProps) {
  const { t } = useTranslation();
  // Node platform detail (os / os_version / device_model) is re-reported
  // whenever the node reconnects, which is not a Gateway transition, so
  // nothing else refetches the node list after it changes. Read the live
  // store record rather than a click-time snapshot, and keep re-reading
  // while the dialog is on screen (ADR-113 D6).
  const nodeId = target?.kind === "node" ? target.id : null;
  const liveNode = useAgentStore((s) =>
    nodeId ? s.nodes.find((n) => n.node_id === nodeId) : undefined,
  );
  const platform = nodePlatformSummary(liveNode);
  useNodeTopologyRefresh(open && nodeId !== null);
  const [perms, setPerms] = useState<ResourcePermissions | null>(null);
  const [users, setUsers] = useState<DirectoryUser[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  /** In-flight admin claim (ADR-087 D7) — separate from `saving` so the
   *  claim button can show its own spinner without disabling the form. */
  const [claiming, setClaiming] = useState(false);
  // Local draft state — committed on Save.
  const [visibility, setVisibility] = useState<string>("private");
  const [guests, setGuests] = useState<Set<string>>(new Set());
  /** Owner draft. `""` is the ownerless value the wire spells `null`;
   *  the `<Dropdown>` needs a real option value to select. */
  const [owner, setOwner] = useState<string>("");
  /** Agent "自启动": starts with its node. Draft + the value the form
   *  opened on, so `dirty` (and the PATCH) only fires on a real change.
   *  Default ON — a bot with no stored preference comes up with its node. */
  const [autoStart, setAutoStart] = useState(true);
  const [autoStartSaved, setAutoStartSaved] = useState(true);
  /** ADR-075 D4: the node's display name (`node_name`). Only nodes have
   *  one — `target.name` is what the sidebar already renders. */
  const [nodeName, setNodeName] = useState<string>("");
  /** Two-step delete: the footer button arms the confirmation, the
   *  ConfirmDialog runs the request. */
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleting, setDeleting] = useState(false);
  /** Separate from `saveError`: that box is labelled "failed to save", and
   *  a refused delete is not a save that went wrong. */
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const closeRef = useRef<HTMLButtonElement>(null);

  /**
   * The resource this form edits, as its ADDRESS — never the `target`
   * object.
   *
   * `target` is a value handed in by the caller, and its object identity
   * is the caller's business: the Setup panel's card builds it inline
   * (`target={{ kind, id, name }}`), so every re-render of that panel — a
   * store tick, an MQTT heartbeat, an unrelated keystroke — produced a
   * fresh object. Keyed on `target`, the loader below re-ran on each one,
   * flipped `loading`, and the form (gated on `perms && !loading`)
   * unmounted for the length of an HTTP round trip: the card visibly
   * flickered between "empty + 确认" and the loaded form, forever.
   *
   * The invariant this restores is the one the effect actually needs:
   * same resource ⇒ one fetch, whatever object churn the caller has.
   * Everything the loader reads is address bytes, so the deps are too.
   */
  const targetKind = target?.kind;
  const targetId = target?.id;
  const targetName = target?.kind === "node" ? (target.name ?? "") : "";
  // Node upgrade verdict for THIS node, from the one snapshot the whole
  // window reads. `online` gates the button too: the apply is dispatched over
  // the control plane, so an offline node would only time out.
  const updateSnapshot = useUpdatesStore((s) => s.snapshot);
  const updateTargetVersion = updateTarget(updateSnapshot);
  const nodeInfo =
    target?.kind === "node"
      ? updateSnapshot?.nodes.find((n) => n.node_id === target.id)
      : undefined;
  // In local mode the Desktop's own installer replaces these binaries, so the
  // node offers no upgrade of its own — the row still shows the version.
  const ownsLocalStack = useGatewayStore((s) => s.localOwnership === "owned");
  const nodeUpdate =
    target?.kind === "node" &&
    !ownsLocalStack &&
    target.online !== false &&
    updateTargetVersion !== "" &&
    nodeUpdateAvailable(updateSnapshot, target.id)
      ? nodeInfo
      : undefined;

  const load = useCallback(async () => {
    if (!open || !targetKind || !targetId) return;
    setLoading(true);
    setError(null);
    try {
      const p =
        targetKind === "agent"
          ? await fetchAgentPermissions(targetId)
          : await fetchNodePermissions(targetId);
      setPerms(p);
      setVisibility(p.visibility);
      setGuests(new Set(p.guests));
      setOwner(p.owner_user_id ?? "");
      // Absent on a Gateway that predates the field: the product default is
      // "on", and showing it off would invite a pointless save.
      setAutoStart(p.auto_start ?? true);
      setAutoStartSaved(p.auto_start ?? true);
    } catch (e) {
      setError(String(e));
      setPerms(null);
    } finally {
      setLoading(false);
    }
    // Best-effort name source. A guest list is an ALREADY-AUTHORIZED
    // roster, not a contact picker, so it must name every id on it —
    // including accounts that are disabled or the caller themself, both
    // of which `/api/users/directory` filters out by design. Rendering a
    // raw UUID there makes the roster unreadable and the one entry the
    // owner most needs to identify (a revoked/departed account) the one
    // they cannot read.
    //
    // `GET /api/users` is admin-only and covers the full set (disabled
    // included), so an admin — the role that can edit this list at all —
    // reads the complete roster from it. Non-admins can only view
    // (`can_attribute: false`) and fall back to the directory; an
    // unresolvable id there degrades to the id, as before.
    //
    // Same admin/non-admin split as `UserList.refetch`.
    const token = useAuthStore.getState().accessToken;
    const isAdmin = useAuthStore.getState().account?.role === "admin";
    if (token) {
      try {
        const rows = isAdmin
          ? (await fetchAccounts(getGatewayUrl(), token)).map((a) => ({
              user_id: a.user_id,
              username: a.username,
              display_name: a.display_name,
              avatar: a.avatar ?? null,
              builtin_avatar: a.builtin_avatar ?? null,
            }))
          : await fetchDirectory(getGatewayUrl(), token);
        setUsers(rows);
      } catch {
        setUsers([]);
      }
    } else {
      setUsers([]);
    }

    // The caller's own account is NOT in either listing's roster when the
    // directory answered: `/api/users/directory` filters `ctx.user_id` out
    // by design (it is a contact picker, ADR-076 §决策 8), and a non-admin
    // never reaches the full roster. So a resource that lists the caller
    // among its guests — the ordinary "I shared this with myself after
    // being made a guest", and always the case for an owner viewing a
    // roster they are on — rendered the caller's own UUID instead of their
    // name. `me` is the one source that can name them, and the owner row
    // below already relies on exactly that.
    //
    // Appended idempotently (`prev.some`), not conditionally on the path:
    // on the admin path `GET /api/users` already returned the caller, so
    // this is a no-op, and on either failure path it leaves the roster
    // carrying the one account it can still name. A `push` guarded only by
    // "is the caller an admin" would miss that last case.
    const self = useAuthStore.getState().account;
    if (self) {
      setUsers((prev) =>
        prev.some((u) => u.user_id === self.user_id)
          ? prev
          : [
              ...prev,
              {
                user_id: self.user_id,
                username: self.username,
                display_name: self.display_name,
                avatar: self.avatar ?? null,
                builtin_avatar: self.builtin_avatar ?? null,
              },
            ],
      );
    }
  }, [open, targetKind, targetId]);

  useEffect(() => {
    void load();
  }, [load]);

  // ADR-075 D4: the display name is the header text, not a permissions
  // field the Gateway returns — seed the draft from the target whenever
  // the dialog opens on a (possibly different) node. Keyed on the
  // resource ADDRESS (`targetKind`/`targetId`) plus the name it seeds
  // from, not on the `target` object: keyed on the object this reset the
  // display-name draft on every caller re-render, i.e. mid-typing.
  useEffect(() => {
    setNodeName(targetName);
    // An armed confirmation must never survive a switch of target: the
    // user clicked Delete on `apk-phone`, cancelled nothing, and the parent
    // reopened the dialog on another node.
    setConfirmDelete(false);
    setDeleting(false);
  }, [targetKind, targetId, targetName]);

  // Focus close on open — keyed on `open` ALONE.
  //
  // This used to share one effect with the Escape listener, which listed
  // `onClose` as a dependency. `AgentList` passes an inline
  // `onClose={() => setPermTarget(null)}`, so a fresh identity arrived on
  // every parent re-render (MQTT session-status ticks, inventory
  // re-broadcasts, the 3 s gateway death-watch probe) and the effect
  // re-ran `focus()`. That stole focus out of the display-name input
  // seconds after it was clicked, and collapsed the owner `<select>`
  // popup — which closes on blur — seconds after it was opened. Nothing
  // was refreshing; focus was simply being re-grabbed on a timer.
  // `useEscapeClose` keeps the listener on the same `[open]` key.
  useEffect(() => {
    if (!open) return;
    closeRef.current?.focus();
  }, [open]);

  // Escape to close (same affordance as the detail dialog). Suspended while
  // the delete confirmation is up: both dialogs listen on `window`, so one
  // keypress would otherwise close the settings dialog behind it too.
  // `inline` keeps its own Escape out of the picture: the card has no modal
  // to dismiss, and closing it would close the whole Setup panel underneath.
  useEscapeClose(open && !inline && !confirmDelete, onClose);

  if (!open || !target) return null;

  const editable = perms?.can_attribute === true;
  // Delete is offered only where the Gateway would accept it: a node that
  // is explicitly offline, managed by this caller. `online === undefined`
  // (the caller did not say) is treated as "not offered" rather than
  // guessed, because the request is certain to be refused with 409.
  const canDeleteNode =
    target.kind === "node" &&
    target.online === false &&
    target.canManage !== false;
  // Agent vocabulary is shared/private, node's is public/private (ADR-087 D6).
  const onValue = target.kind === "agent" ? "shared" : "public";
  const onLabel = t(
    target.kind === "agent" ? "permissionDialog.visibilityShared" : "permissionDialog.visibilityPublic",
  );
  const offLabel = t("permissionDialog.visibilityPrivate");

  // ADR-075 D4: a node's display name is not part of the permissions
  // payload, so it is compared against the value the dialog opened on
  // (`target.name`) rather than against a server read.
  const nameChanged = target.kind === "node" && nodeName !== (target.name ?? "");
  const nameValid = isValidNodeName(nodeName);

  const dirty =
    (perms !== null &&
      (visibility !== perms.visibility ||
        owner !== (perms.owner_user_id ?? "") ||
        guests.size !== perms.guests.length ||
        perms.guests.some((g) => !guests.has(g)) ||
        (target.kind === "agent" && autoStart !== autoStartSaved))) ||
    (nameChanged && nameValid);

  const handleSave = async () => {
    if (!perms || !dirty) return;
    setSaving(true);
    setSaveError(null);
    try {
      // Owner first: a transfer is the write most likely to move the
      // caller's own authority away, and doing it before the guest /
      // visibility writes means those two are evaluated against the
      // record the admin just wrote rather than the one they are
      // replacing.
      if (owner !== (perms.owner_user_id ?? "")) {
        const fn = target.kind === "agent" ? patchAgentOwner : patchNodeOwner;
        await fn(target.id, owner === "" ? null : owner);
      }
      if (visibility !== perms.visibility) {
        const fn = target.kind === "agent" ? patchAgentVisibility : patchNodeVisibility;
        await fn(target.id, visibility);
      }
      if (guests.size !== perms.guests.length || perms.guests.some((g) => !guests.has(g))) {
        const fn = target.kind === "agent" ? patchAgentGuests : patchNodeGuests;
        await fn(target.id, Array.from(guests));
      }
      // Autostart is a separate endpoint on the same row: a rejected write
      // here must not have been folded into the attribution batch above.
      if (target.kind === "agent" && autoStart !== autoStartSaved) {
        await patchAgentAutostart(target.id, autoStart);
      }
      // ADR-075 D4: last, and only for a node. A rename is a separate
      // machine mutation against the node itself; doing it after the
      // attribution writes means an owner transfer that gets rejected
      // (e.g. the node is offline for the rename) does not leave a
      // half-applied name behind in the same click.
      if (nameChanged && nameValid) {
        await patchNodeName(target.id, nodeName);
        // The node republished its info snapshot; the caller refreshes
        // its node list so the sidebar header picks the new name up.
        onRenamedNode?.(target.id, nodeName);
      }
      await load();
      // OK means apply-and-dismiss: one confirm commits every draft in
      // the form and closes it. Cancel (below) is the discard path. The
      // inline card has neither — it stays on screen, and the reload above is
      // what clears `dirty`.
      if (!inline) onClose();
    } catch (e) {
      // `HttpApiError.message` is already the localized denial copy;
      // `String(e)` would re-prefix it with "Error:" and dump raw bodies.
      setSaveError(e instanceof Error ? e.message : String(e));
      // Snap the draft back to the last known server truth. Otherwise the
      // switch keeps showing a value that was never persisted, and the
      // user reads a rejected write as a successful one. The error box
      // above carries the reason (e.g. 409: claim an owner first).
      setVisibility(perms.visibility);
      setGuests(new Set(perms.guests));
      setOwner(perms.owner_user_id ?? "");
      setAutoStart(autoStartSaved);
      if (target.kind === "node") setNodeName(target.name ?? "");
    } finally {
      setSaving(false);
    }
  };

  const toggleGuest = (userId: string) => {
    setGuests((prev) => {
      const next = new Set(prev);
      if (next.has(userId)) next.delete(userId);
      else next.add(userId);
      return next;
    });
  };

  /**
   * Claim this resource for the signed-in admin (ADR-087 D7).
   *
   * An ownerless resource is admin-only and cannot be published, so
   * every agent/node that predates ADR-087 opens in a state where the
   * visibility switch is disabled. This is the recovery path.
   *
   * The claim deliberately does NOT also set visibility. An ownerless
   * row is private by construction, and defaulting the claim to
   * "…and publish it to every logged-in user" would silently widen
   * who can reach the agent — an authorization decision that belongs to
   * the admin, not to this button. Claim, then flip the switch.
   */
  /**
   * Forget this node on the Gateway and revoke its credential.
   *
   * The device is NOT uninstalled, and the confirmation copy has to say so:
   * the agent rows the Gateway holds for a node are a projection of the
   * device's own retained inventory publishes, so they come back with the
   * device. What does not come back is the credential — rejoining now needs
   * a fresh enrollment, which is the only effect that makes this call more
   * than a refresh of a list.
   */
  const handleDeleteNode = async () => {
    if (!target || target.kind !== "node") return;
    setDeleting(true);
    try {
      await deleteNode(target.id);
      onNodeDeleted?.(target.id);
      onClose();
    } catch (e) {
      // `HttpApiError` carries the Gateway's own reason (online / not
      // yours / this machine's node) — that is the message the user needs,
      // not a generic failure.
      setDeleteError(e instanceof Error ? e.message : String(e));
      setConfirmDelete(false);
    } finally {
      setDeleting(false);
    }
  };

  const handleClaim = async () => {
    if (!perms || !target) return;
    const me = useAuthStore.getState().account;
    if (!me) return;
    setClaiming(true);
    setSaveError(null);
    try {
      const fn = target.kind === "agent" ? patchAgentOwner : patchNodeOwner;
      await fn(target.id, me.user_id);
      await load();
    } catch (e) {
      // `HttpApiError.message` is already the localized denial copy;
      // `String(e)` would re-prefix it with "Error:" and dump raw bodies.
      setSaveError(e instanceof Error ? e.message : String(e));
    } finally {
      setClaiming(false);
    }
  };

  // Guests the name source could not resolve (a soft-deleted account, or
  // a Gateway too old for either listing). Kept visible by id so the
  // roster never silently drops an entry on save.
  const dirIds = new Set(users.map((u) => u.user_id));
  const orphanGuests = perms ? perms.guests.filter((g) => !dirIds.has(g)) : [];
  // Owner name. `authStore.account` is the caller's own record, which
  // covers the one case the directory can never answer: an admin who
  // claims a resource becomes its owner, and `/api/users/directory`
  // deliberately excludes the caller (it is a contact picker). It is
  // checked first so the common "owner is me" case resolves even on the
  // non-admin listing path. An id that resolves to neither is a
  // soft-deleted account — the id is shown rather than a blank, so the
  // row never looks ownerless and invite a second claim.
  const me = useAuthStore.getState().account;
  const ownerRec =
    (me && perms?.owner_user_id === me.user_id
      ? { user_id: me.user_id, display_name: me.display_name }
      : undefined) ?? users.find((u) => u.user_id === perms?.owner_user_id);
  const ownerName = perms?.owner_user_id
    ? ownerRec?.display_name ?? perms.owner_user_id
    : null;
  // The admin's pick list, over the roster already fetched above — no
  // second request. Two additions on top of it:
  //
  // 1. The caller themself, if the listing somehow lacks them. On the
  //    admin path `users` comes from `GET /api/users` (the full
  //    roster, caller included) so this is belt-and-braces, but
  //    "assign it to me" is a legitimate and common answer and must
  //    never be missing from the options.
  // 2. An owner whose account resolves to nothing (soft-deleted) is kept
  //    as an option carrying its raw id — the same treatment
  //    `orphanGuests` gets below. Dropping it would make the select
  //    fall back to the first entry, i.e. display one owner while the
  //    record names another.
  const isAdminCaller = me?.role === "admin";
  // Copy — the two `push`/`unshift` below must not mutate the `users`
  // state array they alias, or a re-render compounds the additions.
  const ownerOptions = [...users];
  if (me && !ownerOptions.some((u) => u.user_id === me.user_id)) {
    ownerOptions.unshift({
      user_id: me.user_id,
      username: "",
      display_name: me.display_name,
    });
  }
  if (perms?.owner_user_id && !ownerOptions.some((u) => u.user_id === perms.owner_user_id)) {
    ownerOptions.push({
      user_id: perms.owner_user_id,
      username: "",
      display_name: perms.owner_user_id,
    });
  }
  // An ownerless resource is admin-only and cannot be published (ADR-087
  // D6/D7). The Gateway ships `can_set_visibility` so the switch is
  // disabled rather than offered-then-rejected by a 409. Only an admin
  // may claim, since `PATCH .../owner` is the Admin tier.
  const isOwnerless = perms !== null && perms.owner_user_id === null;
  const canClaim = isOwnerless && isAdminCaller;
  // Owner assignment is the Admin tier (ADR-087 D7), so the picker is
  // rendered for admins only — an owner keeps the read-only text this
  // row has always shown. `editable` is NOT the right gate: it is true
  // for the owner too, and offering a control that 403s is exactly the
  // dead end `can_set_visibility` exists to avoid.
  //
  // `!isOwnerless` keeps one owner control on screen per state: an
  // ownerless row shows the one-click claim below, an owned row shows the
  // picker. Both write the same field, so showing them together is two
  // answers to one question.
  const canAssignOwner = isAdminCaller && editable && !isOwnerless;
  // `can_attribute` gates the form; `can_set_visibility` gates the one
  // write the store would silently normalise away. Absent on a pre-087
  // Gateway — fall back so old Gateways keep working.
  const canSetVisibility = perms?.can_set_visibility ?? perms?.can_attribute ?? true;
  // An ownerless row cannot hold a published value, so the switch is
  // frozen outright: no direction is writable, because the row is
  // private by construction and turning it on is exactly the write the
  // store would undo. `editable` (owner ∨ admin) still gates the rest
  // of the form.
  const visibilityLocked = !editable || (isOwnerless && !canSetVisibility);
  const visibilityHint =
    isOwnerless && !canSetVisibility
      ? t("permissionDialog.needsOwnerHint", { pub: onLabel })
      : visibility === onValue
        ? t("permissionDialog.visibilityOnHint")
        : t("permissionDialog.visibilityOffHint");

  return (
    <div
      className={
        inline
          ? // Inline host (Setup-panel card): no overlay, no positioning — the
            // card already sits in the panel's scroll container. The z-index is
            // dropped with it so the card cannot paint over the app chrome.
            "w-full"
          : "fixed inset-0 z-50 flex items-center justify-center"
      }
    >
      {/* Backdrop — modal host only. */}
      {!inline && (
        <div
          className={DIALOG_BACKDROP_CLASS}
          onClick={onClose}
        />
      )}

      {/* Dialog / card body */}
      <div
        className={
          inline
            ? "w-full"
            : // `dialog-radius`: unlike every other modal this one renders
              // no `role="dialog"`, so the pill mode's frame rule (which
              // matches by role) needs the marker to find it. Frame
              // matches Settings / Search / New (`DIALOG_SHEET_CLASS` +
              // the marker).
              "dialog-radius relative z-10 w-full max-w-md rounded-[18px] border border-border-outer bg-modal-surface shadow-[0_24px_80px_rgba(0,0,0,0.22)]"
        }
      >
        {/* Header — the card's own `ExpandableRow` title replaces it. */}
        {!inline && (
        <div className="flex items-center justify-between border-b border-border-divider px-5 py-3 min-h-[var(--ui-dialog-zone-h)]">
          <h3 className="truncate text-sm font-semibold">
            {/* A node opens here from the sidebar's settings gear, so it is
                titled "Settings" — its first field is that node's own
                display name, and "Permissions" made the gear a lie. An
                agent's dialog really is only permissions, so it keeps
                the ACL wording. */}
            {t(
              target.kind === "node"
                ? "permissionDialog.nodeSettingsTitle"
                : "permissionDialog.title",
            )}
            <span className="ml-1.5 font-normal text-text-tertiary">{target.name}</span>
          </h3>
          <button
            ref={closeRef}
            onClick={onClose}
            className="text-text-tertiary hover:text-text-tertiary"
            aria-label={t("permissionDialog.ariaLabelClose")}
          >
            ✕
          </button>
        </div>
        )}

        {/* Body. The scroll bound is the dialog's: inline, the panel's own
            scroll container already bounds the card and a nested one would
            trap the wheel. */}
        <div
          className={
            inline
              ? // The inline host is a `SETTINGS_SECTION_BODY_CLASS` card,
                // which carries no padding of its own — each row inside a
                // `SettingsSection` brings `px-4`, and the modal's body
                // brings `px-5`. Without one of them the card's rows sat
                // flush against the rounded edge: labels touching the left
                // border and the right-hand control column (switch, state
                // caption, Save) clipped by the card's `overflow-hidden`.
                // `px-4` is the settings-row inset, so the page reads as one
                // of the Setup pages rather than a dialog pasted into one.
                "space-y-3 px-4 py-2 text-xs"
              : cn(DIALOG_BODY_MAX_CLASS, "space-y-4 overflow-y-auto px-5 py-4 text-xs")
          }
        >
          {loading && !perms && (
            <div className="flex items-center justify-center py-8">
              <div className="h-5 w-5 animate-spin rounded-full border-2 border-border-strong border-t-zinc-600 dark:border-t-zinc-300" />
            </div>
          )}

          {error && (
            <ErrorBox message={`${t("permissionDialog.loadFailed")}: ${error}`} onClose={() => setError(null)} />
          )}

          {perms && !loading && (
            <>
              {/* ADR-075 D4: display name — a node-only field, and the
                  ONLY thing here that is not about permissions. It sits
                  first because it is what the header above shows and
                  the most common reason to open this dialog on a node. */}
              {target.kind === "node" && (
                <div className="flex flex-col gap-1">
                  {/* Same row shape as the owner / visibility rows below:
                      label (+hint) left, fixed-width control right. */}
                  <div className="flex items-center justify-between gap-2">
                    <div className="min-w-0">
                      <div className="text-text-secondary">
                        {t("permissionDialog.displayName")}
                      </div>
                      <div className="text-10 text-text-tertiary">
                        {t("permissionDialog.displayNameHint")}
                      </div>
                    </div>
                    <StyledInput
                      data-node-name
                      value={nodeName}
                      onChange={(e) => setNodeName(e.target.value)}
                      disabled={!editable}
                      aria-label={t("permissionDialog.displayName")}
                      aria-invalid={nameChanged && !nameValid}
                      className="w-40 shrink-0"
                    />
                  </div>
                  {nameChanged && !nameValid && (
                    <div className="text-10 text-text-tertiary text-right" role="alert">
                      {t("permissionDialog.displayNameInvalid")}
                    </div>
                  )}
                </div>
              )}

              {/* Read-only platform line — what this node runs on, so "which
                  machine is this?" is answered where the node's settings are
                  edited instead of only in the Settings page's node list. No
                  `editable` gate: the node reports it, nobody sets it. */}
              {target.kind === "node" && platform && (
                <div className="flex items-center justify-between gap-2">
                  <span className="text-text-tertiary">
                    {t("permissionDialog.platform")}
                  </span>
                  <span
                    data-node-platform
                    className="min-w-0 truncate text-right text-text-secondary"
                    title={platform}
                  >
                    {platform}
                  </span>
                </div>
              )}

              {/* This node's version, always — it is the first thing to look
                  at when asking "why is this node not offering an upgrade".
                  The badge and the button appear only when the Gateway
                  (`GET /api/updates`) says this node is behind AND it is
                  online; the apply is authorized by this node's manage list —
                  the same permission that opened this dialog — so a caller
                  without it never sees the button (and would get a 403). */}
              {target.kind === "node" && target.canManage !== false && (
                <div className="flex items-center justify-between gap-2" data-node-update>
                  <span className="text-text-tertiary">{t("settings.version")}</span>
                  <span className="flex min-w-0 items-center gap-2">
                    <span className="truncate text-text-secondary">
                      {nodeInfo?.version ?? "—"}
                    </span>
                    {nodeUpdate && <UpdateBadge version={updateTargetVersion} />}
                    {nodeUpdate && <UpdateApplyButton nodeId={target.id} />}
                  </span>
                </div>
              )}

              {/* Owner — an admin picks any account; everyone else reads it.
                  `PATCH .../owner` is the Admin tier (ADR-087 D7), so this
                  is deliberately NOT gated on `editable`, which is also true
                  for the owner. `data-owner` is on BOTH branches: it marks
                  the cell as THE owner (the guest roster lists them too, so
                  the name alone is ambiguous) and it is what the existing
                  name-resolution assertions address. */}
              <div className="flex items-center justify-between gap-2">
                <span className="text-text-tertiary">{t("permissionDialog.owner")}</span>
                {canAssignOwner ? (
                  <Dropdown
                    size="small"
                    data-owner
                    className="w-40 shrink-0"
                    value={owner}
                    onChange={setOwner}
                    aria-label={t("permissionDialog.owner")}
                    // The empty value is the ownerless record. It stays
                    // pickable: an admin un-assigning a resource is a
                    // legitimate repair (the Gateway accepts `null`), and
                    // hiding it would make the ownerless state
                    // unrepresentable once a row has an owner.
                    placeholder={{
                      value: "",
                      label: t("permissionDialog.ownerUnassigned"),
                      selectable: true,
                    }}
                    options={ownerOptions.map((u) => ({
                      value: u.user_id,
                      label: u.display_name || u.username || u.user_id,
                    }))}
                  />
                ) : (
                  /* `title` so a name too long for the row (or the raw id
                     fallback for a deleted account) is still readable on
                     hover instead of being silently truncated. */
                  <span
                    data-owner
                    className="truncate text-text-secondary"
                    title={ownerName ?? undefined}
                  >
                    {ownerName ?? t("permissionDialog.ownerUnassigned")}
                  </span>
                )}
              </div>

              {/* Ownerless ⇒ admin-only and unpublishable (ADR-087 D6/D7).
                  Without this the only way forward is a hand-written
                  PATCH, so the visibility switch below is a dead end. */}
              {canClaim && (
                <div className="flex flex-col gap-2 rounded-md border border-border-divider bg-surface-secondary/50 px-3 py-2.5">
                  <div className="text-11 text-text-secondary">
                    {t("permissionDialog.claimOwnerHint", {
                      kind: target.kind === "agent" ? t("permissionDialog.agent") : t("permissionDialog.node"),
                      pub: onLabel,
                    })}
                  </div>
                  <button
                    onClick={() => void handleClaim()}
                    disabled={claiming}
                    className="self-start rounded-md bg-accent-strong px-3 py-1.5 text-xs font-medium text-white transition-opacity hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    {claiming ? t("permissionDialog.claiming") : t("permissionDialog.claimOwner")}
                  </button>
                </div>
              )}

              {/* Visibility toggle */}
              <div className="flex items-center justify-between gap-3">
                <div className="min-w-0 flex-1">
                  <div className="text-text-secondary">{t("permissionDialog.visibility")}</div>
                  <div className="text-10 text-text-tertiary">
                    {visibilityHint}
                  </div>
                </div>
                {/* The state caption rides in the switch's own column.
                    It used to be a sibling row that `justify-end`ed itself,
                    which put an orphan line between the Visibility and
                    "Start with node" rows — and in the inline host, with no
                    body padding, hard against the card's right edge where it
                    read as clipped. A column of `switch / caption` keeps the
                    name attached to the control it names at any width.

                    One label, not the old "私有  共享" legend: the track
                    already shows both positions, and naming the state in
                    effect is what a reader actually wants. */}
                <div className="flex shrink-0 flex-col items-end gap-0.5">
                  {/* Shared Switch — do NOT hand-roll a track+thumb toggle here.
                      The previous inline <button> positioned its thumb with only
                      `absolute top-0.5` + `translate-x-*`, no `left-*`. `left: auto`
                      fell back to the thumb's *static* position, which inside a
                      <button> is the inline box under the UA `text-align: center`
                      (Tailwind preflight does not reset it) — so the dot rendered
                      10px right of the leading edge when off, and at 26+16=42px
                      against a 36px track when on, i.e. outside the switch.
                      <Switch> pins `left-0.5` + `top-1/2 -translate-y-1/2`, so the
                      static-position fallback can never apply. */}
                  <Switch
                    checked={visibility === onValue}
                    onChange={(v) => setVisibility(v ? onValue : "private")}
                    disabled={visibilityLocked}
                    aria-label={t("permissionDialog.visibility")}
                  />
                  <span className="text-10 text-text-tertiary">
                    {visibility === onValue ? onLabel : offLabel}
                  </span>
                </div>
              </div>

              {/* "自启动" — agents only: a node has no process table to fill.
                  Written to the same per-instance row as the fields above, and
                  applied by the Gateway when the hosting node comes up. */}
              {target.kind === "agent" && (
                <div className="flex items-center justify-between gap-3">
                  <div className="min-w-0 flex-1">
                    <div className="text-text-secondary">
                      {t("permissionDialog.autoStart")}
                    </div>
                    <div className="text-10 text-text-tertiary">
                      {t("permissionDialog.autoStartHint")}
                    </div>
                  </div>
                  <Switch
                    checked={autoStart}
                    onChange={setAutoStart}
                    disabled={!editable}
                    aria-label={t("permissionDialog.autoStart")}
                  />
                </div>
              )}

              {/* Guests */}
              <div>
                <div className="mb-1 text-text-secondary">{t("permissionDialog.guests")}</div>
                <div className="text-10 mb-2 text-text-tertiary">{t("permissionDialog.guestsHint")}</div>
                {users.length === 0 && orphanGuests.length === 0 ? (
                  <div className="rounded-md border border-border-divider px-3 py-2 text-text-tertiary">
                    {t("permissionDialog.noUsers")}
                  </div>
                ) : (
                  <div className="max-h-44 space-y-0.5 overflow-y-auto rounded-md border border-border-divider px-2 py-1.5">
                    {users.map((u) => (
                      <label
                        key={u.user_id}
                        className={cn(
                          cn("flex cursor-pointer items-center gap-2 rounded px-1.5 py-1", listRowHover),
                          !editable && "cursor-not-allowed opacity-60 hover:bg-transparent",
                        )}
                      >
                        <input
                          type="checkbox"
                          className="accent-[var(--color-accent)]"
                          checked={guests.has(u.user_id)}
                          disabled={!editable}
                          onChange={() => toggleGuest(u.user_id)}
                        />
                        {/* `title` so a long display name survives the
                            `truncate` — the row is the only place a guest
                            is named, so a clipped name is a lost one. */}
                        <span className="truncate" title={u.display_name || u.username}>
                          {u.display_name || u.username}
                        </span>
                        <span className="ml-auto truncate text-10 text-text-tertiary">{u.username}</span>                      </label>
                    ))}
                    {orphanGuests.map((g) => (
                      <label
                        key={g}
                        className={cn("flex cursor-pointer items-center gap-2 rounded px-1.5 py-1", listRowHover)}
                        title={t("permissionDialog.guestUnavailable")}
                      >
                        <input
                          type="checkbox"
                          className="accent-[var(--color-accent)]"
                          checked
                          disabled={!editable}
                          onChange={() => toggleGuest(g)}
                        />
                        <span className="truncate italic text-text-tertiary">{g}</span>
                      </label>
                    ))}
                  </div>
                )}
              </div>

              {!editable && (
                <div className="rounded-md border border-border-divider bg-nav-item-hover px-3 py-2 text-10 text-text-tertiary">
                  {t("permissionDialog.readOnly")}
                </div>
              )}
            </>
          )}

          {saveError && (
            <ErrorBox message={`${t("permissionDialog.saveFailed")}: ${saveError}`} onClose={() => setSaveError(null)} />
          )}

          {deleteError && (
            <ErrorBox message={`${t("permissionDialog.deleteFailed")}: ${deleteError}`} onClose={() => setDeleteError(null)} />
          )}
        </div>

        {/* Footer. `justify-between` because the irreversible action is
            deliberately on the opposite side of the form's own buttons:
            sitting next to Cancel/Confirm is where mis-clicks happen. */}
        <div
          className={
            inline
              ? // A card has no Cancel and no close: Save is the only commit
                // path, and it already disables itself when nothing changed.
                // `px-4` matches the body inset above.
                "flex items-center justify-end gap-2 px-4 pb-2 pt-3"
              : "flex items-center justify-between gap-2 border-t border-border-divider px-5 min-h-[var(--ui-dialog-zone-h)]"
          }
        >
          {canDeleteNode ? (
            <button
              type="button"
              data-testid="permission-dialog-delete-node"
              disabled={deleting}
              onClick={() => setConfirmDelete(true)}
              className="flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium text-danger-icon transition-colors hover:bg-[var(--color-destructive)]/10 disabled:cursor-not-allowed disabled:opacity-50"
            >
              <Trash2 className="h-3.5 w-3.5 shrink-0" />
              {t("permissionDialog.deleteNode")}
            </button>
          ) : (
            // Keeps Cancel/Confirm right-aligned when there is nothing to
            // delete (an online node, an agent, a caller who cannot manage).
            <span />
          )}
          <div className="flex items-center gap-2">
            {!inline && (
              <button
                onClick={onClose}
                className="rounded-md px-3 py-1.5 text-xs font-medium text-text-secondary hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
              >
                {t("common.cancel")}
              </button>
            )}
            {editable && (
              <button
                onClick={() => void handleSave()}
                disabled={!dirty || saving}
                className="rounded-md bg-accent-strong px-3 py-1.5 text-xs font-medium text-white transition-opacity hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-50"
              >
                {t("common.confirm")}
              </button>
            )}
          </div>
        </div>
      </div>

      <ConfirmDialog
        open={confirmDelete}
        title={t("permissionDialog.deleteTitle")}
        message={t("permissionDialog.deleteConfirm", { name: target.name })}
        confirmLabel={t("permissionDialog.deleteConfirmLabel")}
        destructive
        onConfirm={() => void handleDeleteNode()}
        onCancel={() => setConfirmDelete(false)}
      />
    </div>
  );
}
