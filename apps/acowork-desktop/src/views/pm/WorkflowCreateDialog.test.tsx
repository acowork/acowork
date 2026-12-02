/**
 * WorkflowCreateDialog — one-shot draft, mirroring `ProjectCreateDialog`.
 *
 * The contract locked down here is the wiring, not the visuals: the fields
 * (icon / description / members / owner) must reach `createWorkflow`
 * together, the creator must not be offered as a member (the backend seeds
 * them there already), and a step that failed on the way must still be
 * reported after the success toast.
 *
 * Stub strategy mirrors `ProjectCreateDialog.test.tsx`: `vi.mock` the leaf
 * stores (no network, no i18n), assert on the rendered DOM.
 */
import { describe, it, expect, vi, beforeAll, beforeEach } from "vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { DEFAULT_PROJECT_ICON, DEFAULT_WORKFLOW_ICON } from "../../lib/projectIcon";

const SELF = "21a727ee-d2ac-4d7a-9bb1-a846cb34cf3c";
const PEER = "9b3d44cc-1f2e-4a5b-8c9d-0e7f6a5b4c3d";
const AGENT = "8f7be9a6-ddae-46be-8138-264032a70150";

const mocks = vi.hoisted(() => ({
  createWorkflow: vi.fn(),
  fetchAgents: vi.fn(async () => {}),
  showToast: vi.fn(),
}));

vi.mock("../../stores/pm/workflowStore", () => ({
  usePmWorkflowStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({ createWorkflow: mocks.createWorkflow }),
}));

vi.mock("../../stores/agentStore", () => ({
  useAgentStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({
      agents: {
        [AGENT]: {
          meta: {
            instance_id: AGENT,
            agent_id: "com.acowork.project-manager",
            name: "PM",
            avatar: null,
            builtin_avatar: null,
          },
        },
      },
      fetchAgents: mocks.fetchAgents,
    }),
}));

vi.mock("../../stores/authStore", () => ({
  useAuthStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({
      account: {
        user_id: SELF,
        username: "admin",
        display_name: "admin",
        role: "admin",
        language: "zh-CN",
        timezone: "Asia/Shanghai",
        avatar: null,
        builtin_avatar: null,
        created_at: "2026-01-01T00:00:00Z",
        updated_at: "2026-01-01T00:00:00Z",
      },
      accessToken: "t",
      status: "logged_in",
    }),
}));

vi.mock("../../stores/pmUserDirectoryStore", () => ({
  usePmUserDirectoryStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({
      users: [
        {
          user_id: PEER,
          username: "bob",
          display_name: "Bob",
          avatar: null,
          builtin_avatar: null,
          created_at: "2026-01-01T00:00:00Z",
          updated_at: "2026-01-01T00:00:00Z",
        },
      ],
      ownerUserId: SELF,
      loadDirectory: vi.fn(async () => {}),
      reset: vi.fn(),
    }),
}));

vi.mock("../../components/common/ToastProvider", () => ({
  showToast: mocks.showToast,
}));

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { WorkflowCreateDialog } from "./WorkflowCreateDialog";

beforeAll(() => {
  // jsdom implements neither half of the object-URL pair; the preview is not
  // what this test is about, the File handed to the store is.
  Object.defineProperty(URL, "createObjectURL", { value: vi.fn(() => "blob:preview") });
  Object.defineProperty(URL, "revokeObjectURL", { value: vi.fn() });
});

function renderDialog() {
  const onClose = vi.fn();
  render(<WorkflowCreateDialog onClose={onClose} />);
  return onClose;
}

// The leaf-store mocks are module-level singletons; without this the spies
// carry calls (and toast history) from the previous test in the file.
beforeEach(() => {
  vi.clearAllMocks();
});

describe("WorkflowCreateDialog — one-shot draft", () => {
  it("sends icon, description, members and owner in a single draft", async () => {
    mocks.createWorkflow.mockResolvedValue({
      workflow: { id: "w-new", created_by: SELF },
      warnings: [],
    });
    const onClose = renderDialog();

    fireEvent.change(screen.getByLabelText("pm.workflowName"), {
      target: { value: "  nightly  " },
    });
    fireEvent.change(screen.getByLabelText("pm.projectRemark"), {
      target: { value: "runs every night" },
    });
    const file = new File(["x"], "icon.png", { type: "image/png" });
    fireEvent.change(document.querySelector('input[type="file"]')!, {
      target: { files: [file] },
    });
    fireEvent.click(screen.getByRole("button", { name: /PM/ }));
    fireEvent.change(screen.getByLabelText("pm.owner"), {
      target: { value: PEER },
    });

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "common.create" }));
    });

    expect(mocks.createWorkflow).toHaveBeenCalledWith({
      title: "nightly",
      description: "runs every night",
      iconFile: file,
      // a picked file wins; the builtin id is sent as null so it cannot win
      iconBuiltinId: null,
      members: [{ instance_id: AGENT, kind: "agent" }],
      ownerId: PEER,
    });
    expect(onClose).toHaveBeenCalled();
  });

  it("does not offer the creator as a member candidate", () => {
    // `create_workflow_as` already seeds `members` with the caller, so an
    // "admin" row here would be an invite the server refuses (409).
    renderDialog();
    const rows = screen.getAllByRole("button", { pressed: false });
    expect(rows.map((r) => r.textContent?.trim())).toEqual(["PM", "Bob"]);
  });

  it("reports the steps that did not land, after the success toast", async () => {
    mocks.createWorkflow.mockResolvedValue({
      workflow: { id: "w-new", created_by: SELF },
      warnings: ["member"],
    });
    renderDialog();
    fireEvent.change(screen.getByLabelText("pm.workflowName"), {
      target: { value: "nightly" },
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "common.create" }));
    });

    expect(mocks.showToast).toHaveBeenCalledWith(
      expect.objectContaining({ message: "pm.createWarnMember" }),
    );
    const toasts = mocks.showToast.mock.calls.map((c) => c[0].type);
    expect(toasts).toEqual(["success", "warning"]);
  });

  it("refuses an empty title without calling the store", async () => {
    renderDialog();
    fireEvent.click(screen.getByRole("button", { name: "common.create" }));
    expect(mocks.showToast).toHaveBeenCalledWith(
      expect.objectContaining({ message: "pm.newWorkflowTitleRequired" }),
    );
    expect(mocks.createWorkflow).not.toHaveBeenCalled();
  });

  it("uses the shared icon picker, not a bespoke upload control", () => {
    renderDialog();
    expect(screen.getByRole("button", { name: "pm.iconPicker.title" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "pm.iconPicker.upload" })).toBeNull();
  });

  it("defaults the icon to the workflow artwork, not the project one", () => {
    // A draft has no id or metadata, so the picker cannot infer the container
    // from `mode` alone; it must be told. Getting this wrong shows the project
    // icon while the workflow is being created and the right one right after.
    const { container } = render(<WorkflowCreateDialog onClose={vi.fn()} />);
    const preview = container.querySelector("img");
    expect(preview?.getAttribute("src")).toBe(DEFAULT_WORKFLOW_ICON);
    expect(preview?.getAttribute("src")).not.toBe(DEFAULT_PROJECT_ICON);
  });
});
