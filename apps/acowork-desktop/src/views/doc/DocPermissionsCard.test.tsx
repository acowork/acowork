/**
 * Self-check for library Owner transfer on `DocPermissionsCard`.
 *
 * ACL editing is already exercised through the live panel; this file locks
 * the Owner wiring that mirrors `DocLibraryDialog`:
 * - Owner dropdown only appears for root-level libraries;
 * - save never ships `owner` unless the user actually changed the dropdown
 *   (legacy libraries with a missing `creator` must not 403 on no-op save);
 * - picking someone else calls `updateLibrary({ owner })`.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { DOC_ROOT_DIR_ID } from "../../lib/doc-types";

const SELF = "21a727ee-d2ac-4d7a-9bb1-a846cb34cf3c";
const PEER = "9b3d44cc-1f2e-4a5b-8c9d-0e7f6a5b4c3d";
/** ADR-073 agent 实例 UUID —— MCP 面 `actor` 的取值，也是 ACL principal。 */
const AGENT = "8f7be9a6-ddae-46be-8138-264032a70150";
const LIB_ID = "dir-lib";
const NESTED_ID = "dir-nested";

const mocks = vi.hoisted(() => ({
  getPermissions: vi.fn(),
  setPermissions: vi.fn(),
  updateLibrary: vi.fn(),
  refreshVisible: vi.fn(),
  showToast: vi.fn(),
  fetchDirectory: vi.fn(),
  agentCandidates: [] as Array<{
    instance_id: string;
    kind: "agent";
    displayName: string;
    unresolved: boolean;
  }>,
  nodes: {} as Record<string, { dirs: Array<{ dir_id: string; name: string }>; files: unknown[]; path: string }>,
}));

vi.mock("../../lib/doc-api", () => ({
  getProjectDocs: () => Promise.resolve({ library: null, projects: [] }),
  getWorkflowDocs: () => Promise.resolve({ library: null, workflows: [] }),
  getPermissions: (...args: unknown[]) => mocks.getPermissions(...args),
  setPermissions: (...args: unknown[]) => mocks.setPermissions(...args),
}));

vi.mock("../../lib/auth-api", () => ({
  fetchAccounts: vi.fn(),
  fetchDirectory: (...args: unknown[]) => mocks.fetchDirectory(...args),
}));

vi.mock("../../lib/config", () => ({
  getGatewayUrl: () => "http://gateway.test",
}));

vi.mock("../../stores/authStore", () => ({
  useAuthStore: Object.assign(
    (selector: (s: Record<string, unknown>) => unknown) =>
      selector({
        account: { user_id: SELF, username: "admin", display_name: "Nicholas", role: "user" },
        accessToken: "tok",
      }),
    {
      getState: () => ({
        account: { user_id: SELF, username: "admin", display_name: "Nicholas", role: "user" },
        accessToken: "tok",
      }),
    },
  ),
}));

vi.mock("../../stores/doc/treeStore", () => ({
  useDocTreeStore: Object.assign(
    (selector: (s: Record<string, unknown>) => unknown) =>
      selector({
        nodes: mocks.nodes,
        updateLibrary: mocks.updateLibrary,
        refreshVisible: mocks.refreshVisible,
      }),
    {
      getState: () => ({
        nodes: mocks.nodes,
        updateLibrary: mocks.updateLibrary,
        refreshVisible: mocks.refreshVisible,
      }),
    },
  ),
}));

vi.mock("../../components/common/ToastProvider", () => ({
  showToast: mocks.showToast,
}));

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({
    t: (key: string) => key,
  }),
}));

vi.mock("../pm/pmMembers", () => ({
  useInviteCandidates: () => ({
    agents: mocks.agentCandidates,
    humans: [
      { instance_id: SELF, kind: "user", displayName: "Nicholas", unresolved: false },
      { instance_id: PEER, kind: "user", displayName: "Bob", unresolved: false },
    ],
  }),
}));

import { DocPermissionsCard } from "./DocPermissionsCard";

beforeEach(() => {
  vi.clearAllMocks();
  mocks.nodes = {
    [DOC_ROOT_DIR_ID]: {
      dirs: [{ dir_id: LIB_ID, name: "研发" }],
      files: [],
      path: "",
    },
    [LIB_ID]: {
      dirs: [{ dir_id: NESTED_ID, name: "子目录" }],
      files: [],
      path: "研发",
    },
  };
  mocks.fetchDirectory.mockResolvedValue([
    { user_id: PEER, username: "bob", display_name: "Bob", avatar: null, builtin_avatar: null },
  ]);
  mocks.getPermissions.mockResolvedValue({
    kind: "dir",
    id: LIB_ID,
    creator: SELF,
    explicit: null,
    effective: null,
    can_manage: true,
  });
  mocks.updateLibrary.mockResolvedValue(true);
  mocks.setPermissions.mockResolvedValue(undefined);
});

async function renderReady(props: { kind: "dir" | "doc"; id: string; name: string }) {
  await act(async () => {
    render(<DocPermissionsCard {...props} />);
  });
  await waitFor(() => {
    expect(screen.queryByText("doc.permissions.save")).toBeTruthy();
  });
}

describe("DocPermissionsCard agent principals", () => {
  it("lists agent instances and ships them as ACL principals", async () => {
    mocks.agentCandidates = [
      { instance_id: AGENT, kind: "agent", displayName: "文档助手", unresolved: false },
    ];
    await renderReady({ kind: "dir", id: LIB_ID, name: "研发" });
    fireEvent.click(screen.getByRole("radio", { name: "doc.permissions.mode_custom" }));
    // Agent 也是可勾选主体，勾上默认 view。
    const box = screen.getByRole("checkbox", { name: "文档助手" }) as HTMLInputElement;
    expect(box.checked).toBe(false);
    fireEvent.click(box);
    await act(async () => {
      fireEvent.click(screen.getByText("doc.permissions.save"));
    });
    await waitFor(() => {
      expect(mocks.setPermissions).toHaveBeenCalled();
    });
    const acl = mocks.setPermissions.mock.calls[0][2] as Array<{
      principal: string;
      role: string;
    }>;
    expect(acl).toEqual(
      expect.arrayContaining([
        { principal: SELF, role: "edit" },
        { principal: AGENT, role: "view" },
      ]),
    );
  });
});

describe("DocPermissionsCard library owner", () => {
  it("shows the owner dropdown only for a root-level library", async () => {
    await renderReady({ kind: "dir", id: LIB_ID, name: "研发" });
    expect(screen.getByLabelText("doc.library.owner")).toBeTruthy();
  });

  it("hides the owner dropdown for a nested folder", async () => {
    mocks.getPermissions.mockResolvedValue({
      kind: "dir",
      id: NESTED_ID,
      creator: SELF,
      explicit: null,
      effective: null,
      can_manage: true,
    });
    await renderReady({ kind: "dir", id: NESTED_ID, name: "子目录" });
    expect(screen.queryByLabelText("doc.library.owner")).toBeNull();
  });

  it("does not ship owner on save when the dropdown was not touched", async () => {
    await renderReady({ kind: "dir", id: LIB_ID, name: "研发" });
    // Flip ACL so Save enables without touching owner.
    fireEvent.click(screen.getByRole("radio", { name: "doc.permissions.mode_private" }));
    await act(async () => {
      fireEvent.click(screen.getByText("doc.permissions.save"));
    });
    await waitFor(() => {
      expect(mocks.setPermissions).toHaveBeenCalled();
    });
    expect(mocks.updateLibrary).not.toHaveBeenCalled();
  });

  it("ships owner once the user picks someone else", async () => {
    await renderReady({ kind: "dir", id: LIB_ID, name: "研发" });
    fireEvent.change(screen.getByLabelText("doc.library.owner"), {
      target: { value: PEER },
    });
    await act(async () => {
      fireEvent.click(screen.getByText("doc.permissions.save"));
    });
    await waitFor(() => {
      expect(mocks.updateLibrary).toHaveBeenCalledWith(LIB_ID, { owner: PEER });
    });
    expect(mocks.setPermissions).not.toHaveBeenCalled();
  });

  it("never ships owner for a library that has no creator when untouched", async () => {
    mocks.getPermissions.mockResolvedValue({
      kind: "dir",
      id: LIB_ID,
      creator: null,
      explicit: null,
      effective: null,
      can_manage: true,
    });
    await renderReady({ kind: "dir", id: LIB_ID, name: "研发" });
    expect(screen.getAllByText("doc.library.ownerUnset").length).toBeGreaterThan(0);
    // ACL change alone must not invent an owner transfer.
    fireEvent.click(screen.getByRole("radio", { name: "doc.permissions.mode_private" }));
    await act(async () => {
      fireEvent.click(screen.getByText("doc.permissions.save"));
    });
    await waitFor(() => {
      expect(mocks.setPermissions).toHaveBeenCalled();
    });
    expect(mocks.updateLibrary).not.toHaveBeenCalled();
  });

  it("Custom save always includes the creator with edit, even if only a guest is checked", async () => {
    await renderReady({ kind: "dir", id: LIB_ID, name: "研发" });
    fireEvent.click(screen.getByRole("radio", { name: "doc.permissions.mode_custom" }));
    // Creator row is locked checked (Owner tag); guest gets toggled on.
    const creatorBox = screen.getByRole("checkbox", { name: "Nicholas" }) as HTMLInputElement;
    expect(creatorBox.checked).toBe(true);
    expect(creatorBox.disabled).toBe(true);
    fireEvent.click(screen.getByRole("checkbox", { name: "Bob" }));
    await act(async () => {
      fireEvent.click(screen.getByText("doc.permissions.save"));
    });
    await waitFor(() => {
      expect(mocks.setPermissions).toHaveBeenCalled();
    });
    const acl = mocks.setPermissions.mock.calls[0][2] as Array<{
      principal: string;
      role: string;
    }>;
    expect(acl).toEqual(
      expect.arrayContaining([
        { principal: SELF, role: "edit" },
        { principal: PEER, role: "view" },
      ]),
    );
  });
});
