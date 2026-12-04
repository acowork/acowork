/**
 * Save-path contract (the P0 fix).
 *
 * The old dialog believed `CreateTask` had no `assignee` / `due_at`, so it
 * created the row and then issued a second `updateTask` for those three fields.
 * The server has always accepted them (`CreateTask` in
 * `core/acowork-pm/src/types.rs`), so the extra call bought a round-trip and a
 * failure window: when it failed, the toast said "save failed" while an
 * unassigned row stayed on the board.
 *
 * These pin "one call on create" and, to keep the guard honest, "the one second
 * call that IS required" — a parent change, which the server only accepts
 * through the explicit reparent endpoint.
 *
 * Separate file because `./pmMembers` is mocked here (the save path needs a
 * stable member list, not the real resolver) and `useTaskForm.test.ts` pins the
 * real `memberOptions` mapping against ADR-073. Vitest mocks are file-scoped.
 */
import { act, renderHook, waitFor } from "@testing-library/react";
import { isoToLocalDateTime, localDateTimeToIso, useTaskForm } from "./useTaskForm";
import { nowDateTimeField } from "../../components/common/calendarGrid";
import { createTask, reparentTask, updateTask } from "../../lib/pm-api";

vi.mock("../../lib/pm-api", () => ({
  createTask: vi.fn(async () => ({ id: "t-new" })),
  updateTask: vi.fn(async () => ({ id: "t-1" })),
  reparentTask: vi.fn(async () => ({})),
}));

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

const stores = vi.hoisted(() => ({
  members: [{ instance_id: "u-1", kind: "user" as const, added_at: "2026-10-08T07:22:18Z" }],
  reload: vi.fn(async () => {}),
}));

vi.mock("../../stores/agentStore", () => ({
  useAgentStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({ agents: {}, fetchAgents: vi.fn(async () => {}) }),
}));

vi.mock("../../stores/pm/boardStore", () => ({
  usePmBoardStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({ tasks: [], reload: stores.reload }),
}));

vi.mock("../../stores/pm/projectStore", () => ({
  usePmProjectStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({ projects: [{ id: "p-1", members: stores.members }] }),
}));

vi.mock("../../stores/userProfileStore", () => ({
  useUserProfileStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({ profile: { displayName: "admin" } }),
}));

vi.mock("./pmMembers", () => ({
  memberOptions: () => [{ value: "u-1", label: "admin" }],
  reviewerOptions: () => [{ value: "u-1", label: "admin" }],
  useSelfAccount: () => ({ user_id: "u-1", username: "admin", display_name: "admin" }),
  usePmDirectoryUsers: () => [],
}));

const row = (over: Record<string, unknown> = {}) =>
  ({
    id: "t-1",
    project_id: "p-1",
    title: "旧标题",
    description: "",
    type: "task",
    status: "pending",
    review_status: "approved",
    priority: "normal",
    assignee: null,
    due_at: null,
    start_at: null,
    dispatched_at: null,
    dispatch_attempts: 0,
    depends_on: [],
    attachments: [],
    result: null,
    created_by: "u-1",
    created_at: "2026-10-05T02:35:00Z",
    updated_at: "2026-10-05T02:35:00Z",
    claimed_at: null,
    submitted_at: null,
    is_blocked: false,
    blocked_by: [],
    depth: 0,
    parent_id: null,
    ...over,
  }) as never;

describe("useTaskForm save path", () => {
  beforeEach(() => {
    vi.mocked(createTask).mockClear();
    vi.mocked(updateTask).mockClear();
    vi.mocked(reparentTask).mockClear();
  });

  it("creates in one call carrying assignee and both dates", async () => {
    const { result } = renderHook(() => useTaskForm({ projectId: "p-1" }));

    act(() => result.current.setTitle("新任务"));
    act(() => result.current.setAssignee("u-1"));
    act(() => result.current.setReviewer("u-1"));
    act(() => result.current.setDueAt("2026-10-30T08:30"));
    act(() => result.current.setStartAt("2026-10-20T08:30"));

    let outcome: Awaited<ReturnType<typeof result.current.save>> | undefined;
    await act(async () => {
      outcome = await result.current.save();
    });

    expect(outcome?.ok).toBe(true);
    expect(createTask).toHaveBeenCalledTimes(1);
    expect(createTask).toHaveBeenCalledWith("p-1", {
      title: "新任务",
      description: undefined,
      type: "task",
      priority: "normal",
      assignee: "u-1",
      reviewer_id: "u-1",
      due_at: localDateTimeToIso("2026-10-30T08:30"),
      start_at: localDateTimeToIso("2026-10-20T08:30"),
      parent_task_id: null,
      depends_on: [],
    });
    // The regression: no follow-up PATCH.
    expect(updateTask).not.toHaveBeenCalled();
    expect(stores.reload).toHaveBeenCalledTimes(1);
  });

  /// 审批人没选时发的是 `null` —— 服务端把它读作"跟随容器 owner"。
  /// 这一条防的是把默认值当空白：发 undefined 会让三态字段读成"不修改"，
  /// 编辑一个已有显式审批人的任务时就永远清不掉。
  it("sends reviewer_id: null when the approver is left on the default", async () => {
    const { result } = renderHook(() => useTaskForm({ projectId: "p-1" }));

    act(() => result.current.setTitle("新任务"));

    await act(async () => {
      await result.current.save();
    });

    expect(createTask).toHaveBeenCalledTimes(1);
    expect(vi.mocked(createTask).mock.calls[0][1].reviewer_id).toBeNull();
  });

  it("defaults the start time to now — a task with no start time is never dispatched", async () => {
    const { result } = renderHook(() => useTaskForm({ projectId: "p-1" }));

    act(() => result.current.setTitle("新任务"));
    act(() => result.current.setAssignee("u-1"));

    await act(async () => {
      await result.current.save();
    });

    expect(createTask).toHaveBeenCalledTimes(1);
    // 当前的本地分钟（≤ now → 到期即派发），不是空。
    expect(vi.mocked(createTask).mock.calls[0][1].start_at).toBe(
      localDateTimeToIso(nowDateTimeField()),
    );
  });

  it("keeps the stored start time on edit — an edit must not reschedule a task", async () => {
    const stored = "2026-10-20T00:00:00Z";
    const initial = row({ start_at: stored });
    const { result } = renderHook(() => useTaskForm({ projectId: "p-1", initial }));

    act(() => result.current.setTitle("改过的标题"));
    await act(async () => {
      await result.current.save();
    });

    // 编辑走的是"存的值"，不是缺省的 now——否则一次改名就把排期抹平了。
    expect(updateTask).toHaveBeenCalledWith(
      "t-1",
      expect.objectContaining({ start_at: localDateTimeToIso(isoToLocalDateTime(stored)) }),
    );
  });

  // 回归：对话框曾经把每条依赖硬编码成 `kind: "relates"` 保存，于是任何一张
  // 卡只要被这个 dialog 保存过一次，它的**全部** blocks 依赖就当场降级成不参与
  // 任何闸门的 relates —— Q1 验收门那 8 条真依赖会一夜之间失效。这里同时钉住
  // 两件事：blocks 边保存后仍是 blocks；历史遗留的 relates 边在保存时被修回 blocks。
  it("saves dependencies as blocking — a dialog save must never downgrade them", async () => {
    const initial = row({
      depends_on: [
        { task_id: "t-blocks", kind: "blocks" },
        { task_id: "t-legacy", kind: "relates" },
        // ADR-125: 一条显式收紧的边。第二次被这条 dialog 保存时它必须还是
        // approved —— 保存路径把 `unblocks_on` 抹回缺省，等于把一个"等人验收"
        // 的闸门悄悄打开，和当年 relates 那个坑是同一个形状。
        { task_id: "t-strict", kind: "blocks", unblocks_on: "approved" },
      ],
    });
    const { result } = renderHook(() => useTaskForm({ projectId: "p-1", initial }));

    act(() => result.current.setTitle("改过的标题"));
    await act(async () => {
      await result.current.save();
    });

    expect(updateTask).toHaveBeenCalledWith(
      "t-1",
      expect.objectContaining({
        depends_on: [
          { task_id: "t-blocks", kind: "blocks", unblocks_on: "submitted" },
          { task_id: "t-legacy", kind: "blocks", unblocks_on: "submitted" },
          { task_id: "t-strict", kind: "blocks", unblocks_on: "approved" },
        ],
      }),
    );
  });

  // ADR-125 D7：指向上游 checkpoint/bug 的边只能是 approved —— 服务端会 400。
  // 表单在"建边"和"保存"两处都按同一条规则算，用户看到的是开关按不动，
  // 而不是保存之后一句他无法解释的错误。
  it("never lets an edge into a conclusion task be saved as submitted", async () => {
    const initial = row({ depends_on: [] });
    const { result } = renderHook(() =>
      useTaskForm({
        projectId: "p-1",
        initial,
        upstreamTypeFor: (id) => (id === "t-checkpoint" ? "checkpoint" : "task"),
      }),
    );

    // 建边时就已经是收紧态：不需要用户先踩一次 400 才知道
    act(() => result.current.toggleDependency("t-checkpoint"));
    expect(result.current.values.dependsOn).toEqual([
      { id: "t-checkpoint", gate: "approved" },
    ]);
    // 想放宽也放不开：方向被挡在表单里，边不会写坏
    act(() => result.current.setDependencyGate("t-checkpoint", "submitted"));
    expect(result.current.values.dependsOn[0].gate).toBe("approved");

    await act(async () => {
      await result.current.save();
    });
    expect(updateTask).toHaveBeenCalledWith(
      "t-1",
      expect.objectContaining({
        depends_on: [
          { task_id: "t-checkpoint", kind: "blocks", unblocks_on: "approved" },
        ],
      }),
    );
  });

  it("leaves an ordinary edge on the default gate", () => {
    const initial = row({ depends_on: [] });
    const { result } = renderHook(() =>
      useTaskForm({
        projectId: "p-1",
        initial,
        upstreamTypeFor: () => "task",
      }),
    );
    act(() => result.current.toggleDependency("t-plain"));
    expect(result.current.values.dependsOn).toEqual([
      { id: "t-plain", gate: "submitted" },
    ]);
  });

  it("joins the run that is already on the wire instead of creating a second row", async () => {
    // Two clicks inside one frame both pass the `disabled` check (that state
    // only lands on the next render), so the guard has to live in the save
    // path itself: the second call joins the first run.
    let release: (() => void) | undefined;
    vi.mocked(createTask).mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          release = () => resolve({ id: "t-new" } as never);
        }),
    );
    const { result } = renderHook(() => useTaskForm({ projectId: "p-1" }));
    act(() => result.current.setTitle("新任务"));

    let first: Promise<Awaited<ReturnType<typeof result.current.save>>> | undefined;
    let second: Promise<Awaited<ReturnType<typeof result.current.save>>> | undefined;
    await act(async () => {
      first = result.current.save();
      second = result.current.save();
      release?.();
    });

    await expect(first).resolves.toMatchObject({ ok: true, taskId: "t-new" });
    await expect(second).resolves.toMatchObject({ ok: true, taskId: "t-new" });
    expect(createTask).toHaveBeenCalledTimes(1);
  });

  it("reset puts the row back — a discarded draft must not survive into the next edit", () => {
    // The form stays mounted across view <-> edit, so "cancel" that only flips
    // the mode would show the abandoned values again on the next 编辑.
    const initial = row({ title: "Persisted title" });
    const { result } = renderHook(() => useTaskForm({ projectId: "p-1", initial }));
    act(() => result.current.setTitle("Typed then abandoned"));
    expect(result.current.dirty).toBe(true);

    act(() => result.current.reset());
    expect(result.current.values.title).toBe("Persisted title");
    expect(result.current.dirty).toBe(false);
  });

  it("edits with one update, and reparents only when the parent moved", async () => {
    const initial = row({ parent_id: "t-old" });
    const { result } = renderHook(() => useTaskForm({ projectId: "p-1", initial }));
    act(() => result.current.setTitle("改过的标题"));
    await act(async () => {
      await result.current.save();
    });
    expect(updateTask).toHaveBeenCalledTimes(1);
    expect(updateTask).toHaveBeenCalledWith(
      "t-1",
      expect.objectContaining({ title: "改过的标题", assignee: null }),
    );
    expect(reparentTask).not.toHaveBeenCalled();
    expect(createTask).not.toHaveBeenCalled();

    act(() => result.current.setParentId("t-other"));
    await act(async () => {
      await result.current.save();
    });
    expect(reparentTask).toHaveBeenCalledWith("t-1", "t-other");
  });

  it("refuses an empty title without touching the server", async () => {
    const { result } = renderHook(() => useTaskForm({ projectId: "p-1" }));
    let outcome: Awaited<ReturnType<typeof result.current.save>> | undefined;
    await act(async () => {
      outcome = await result.current.save();
    });
    expect(outcome).toEqual({ ok: false, reason: "title_required" });
    expect(createTask).not.toHaveBeenCalled();
    expect(updateTask).not.toHaveBeenCalled();
  });

  it("reports a server failure instead of leaving a half-saved row unspoken", async () => {
    vi.mocked(createTask).mockRejectedValueOnce(new Error("boom"));
    const { result } = renderHook(() => useTaskForm({ projectId: "p-1" }));
    act(() => result.current.setTitle("x"));
    let outcome: Awaited<ReturnType<typeof result.current.save>> | undefined;
    await act(async () => {
      outcome = await result.current.save();
    });
    expect(outcome).toEqual({ ok: false, reason: "failed", message: "boom" });
    await waitFor(() => expect(result.current.saving).toBe(false));
  });

  it("tracks dirty against the row it was opened with", async () => {
    const initial = row();
    const { result } = renderHook(() => useTaskForm({ projectId: "p-1", initial }));
    expect(result.current.dirty).toBe(false);
    act(() => result.current.setPriority("urgent"));
    expect(result.current.dirty).toBe(true);
    act(() => result.current.setPriority("normal"));
    expect(result.current.dirty).toBe(false);
  });
});
