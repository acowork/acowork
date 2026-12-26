/**
 * TaskCard — 两条硬约束。
 *
 * 1. clean-style soft card：单层 `rounded-[14px]` + soft fill；标题 / 元信息
 *    用发丝分隔，不再走 ListBox 的 panel-block / panel-inset 两段。
 * 2. 源卡片绝不贴 dnd-kit 的 active transform。看板用 `<DragOverlay>` 画跟随
 *    指针的那一份，而 `ActiveDraggableContext` 的 transform 带 scaleX/scaleY
 *    （dnd-kit core `adjustScale` = overRect / activeNodeRect）：指针还在源卡片
 *    上时比值恰为 1（看起来正常），一进目标列就按整列 rect 放大数倍，再被列的
 *    `overflow-hidden` 裁掉。这条断言钉的是「不贴回去」。
 */
import { describe, expect, it, vi } from "vitest";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { render, screen } from "@testing-library/react";
import { DndContext } from "@dnd-kit/core";
import { TaskCard } from "./TaskCard";
import type { PmTaskResponse } from "../../lib/pm-types";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

vi.mock("../../stores/pm/healthStore", () => ({
  usePmHealthStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({ healthy: true }),
}));

vi.mock("../../stores/pm/boardStore", () => ({
  usePmBoardStore: Object.assign(
    (selector: (s: Record<string, unknown>) => unknown) =>
      selector({ childrenOf: () => [], tasks: [] }),
    { getState: () => ({ childrenOf: () => [] }) },
  ),
}));

vi.mock("./pmMembers", () => ({
  useActorLabel: () => null,
}));

const __dirname = dirname(fileURLToPath(import.meta.url));

function task(over: Partial<PmTaskResponse> = {}): PmTaskResponse {
  return {
    id: "t-1",
    project_id: "p-1",
    title: "Task 1",
    description: "",
    type: "task",
    status: "pending",
    review_status: "not_required",
    priority: "normal",
    assignee: null,
    due_at: null,
    start_at: null,
    dispatched_at: null,
    dispatch_attempts: 0,
    depends_on: [],
    attachments: [],
    result: null,
    created_by: "human",
    created_at: "2026-10-01T00:00:00Z",
    updated_at: "2026-10-01T00:00:00Z",
    claimed_at: null,
    submitted_at: null,
    is_blocked: false,
    blocked_by: [],
    depth: 0,
    parent_id: null,
    ...over,
  };
}

function renderCard(
  over: Partial<PmTaskResponse> = {},
  props: { blastRadius?: number; depth?: number } = {},
) {
  return render(
    <DndContext>
      <TaskCard task={task(over)} onOpenTask={() => {}} {...props} />
    </DndContext>,
  );
}

describe("TaskCard card grammar", () => {
  it("uses the shared raised card face at the top level", () => {
    renderCard();
    const card = screen.getByLabelText("Task 1");

    expect(card.className).toContain("overflow-hidden");
    expect(card.className).toContain("rounded-[14px]");
    // A repeated card on a 92% panel takes the quieter rung (98%) — the same
    // face the rail switcher's active pill wears, so the two agree.
    expect(card.className).toContain("bg-panel-block");
    expect(card.className).toContain("card-lift");
    expect(card.className).not.toContain("bg-black/[0.04]");

    // Title + meta (review adds a third soft strip).
    expect(card.children).toHaveLength(2);
    const body = card.children[1] as HTMLElement;
    expect(body.className).toContain("border-t");
    // The meta strip stays a hairline inside the card — a second face inside a
    // floating card is two floats stacked.
    expect(body.className).not.toContain("bg-panel-inset");
    expect(body.className).not.toContain("card-lift");
  });

  it("keeps a subtask a wash inside its floating parent", () => {
    renderCard({}, { depth: 1 });
    const card = screen.getByLabelText("Task 1");

    expect(card.className).toContain("bg-black/[0.04]");
    expect(card.className).not.toContain("card-lift");
  });

  it("adds the review band as a third soft segment with pill CTAs", () => {
    renderCard({ status: "submitted" });
    const card = screen.getByLabelText("Task 1");
    expect(card.children).toHaveLength(3);
    const review = card.children[2] as HTMLElement;
    expect(review.className).toContain("border-t");
    expect(review.className).toContain("bg-warning-surface");
    expect(
      screen.getByRole("button", { name: "✓ pm.review.approve" }).className,
    ).toContain("rounded-full");
  });
});

describe("TaskCard 待审批红点", () => {
  // 红点挂在标题上：用户是扫标题找要裁决的卡，不是读审核条。
  it("dots the title while the task waits for a human", () => {
    renderCard({ status: "submitted" });
    expect(screen.getByTestId("task-review-dot")).toBeTruthy();
  });

  it("dots nothing when the task is not up for review", () => {
    renderCard({ status: "in_progress" });
    expect(screen.queryByTestId("task-review-dot")).toBeNull();
  });
});

describe("TaskCard 驳回影响面（ADR-125 D12）", () => {
  // 驳回会连带撤回基于这次提交的下游产出。数字必须在**点之前**出现在卡上：
  // 点完再从活动流里发现就晚了，而人类并不知道自己刚撤掉了什么。
  //
  // 数字由看板算好传入（跨列关系卡片自己看不到），所以这里给的是**入参**，
  // 不是全局数组 —— 卡片不再订阅 `tasks`，这是分层修正的一部分。
  it("shows the blast radius the board handed down", () => {
    renderCard({ status: "submitted" }, { blastRadius: 2 });
    expect(screen.getByTestId("rejection-blast-radius").textContent).toBe(
      "pm.review.blastRadius",
    );
  });

  it("stays silent when nothing was built on this submission", () => {
    renderCard({ status: "submitted" }, { blastRadius: 0 });
    expect(screen.queryByTestId("rejection-blast-radius")).toBeNull();
  });
});

describe("TaskCard 批准按钮", () => {
  // 批准是主操作，跟全局高亮色走（换强调色/深色主题一起变）；绿色是状态色，
  // 钉在按钮上等于把主题甩掉了。
  it("uses the global highlight token, not the ok status color", () => {
    renderCard({ status: "submitted" });
    const approve = screen.getByRole("button", { name: /pm\.review\.approve/ });
    expect(approve.className).toContain("bg-accent-strong");
    expect(approve.className).not.toContain("bg-ok-solid");
  });
});

describe("TaskCard 查看执行", () => {
  // 这颗按钮的关键就是"哪些状态有东西可看"：三种跑过的状态都出，没跑过的
  // 状态不出（否则点了只会弹"未找到执行会话"）。
  const find = () => screen.queryByRole("button", { name: /pm\.review\.openExec/ });

  it.each(["in_progress", "submitted", "done"] as const)("shows on %s", (status) => {
    renderCard({ status });
    expect(find()).not.toBeNull();
  });

  it.each(["pending", "rejected", "cancelled"] as const)("hides on %s", (status) => {
    renderCard({ status });
    expect(find()).toBeNull();
  });
});

describe("TaskCard drag source", () => {
  it("never mirrors the active draggable transform (scale would blow the card up)", () => {
    const source = readFileSync(resolve(__dirname, "TaskCard.tsx"), "utf8");
    // 跟随指针的那一份由 KanbanBoard 的 <DragOverlay> 负责。
    expect(source).not.toContain("CSS.Transform.toString");
    expect(source).not.toContain("CSS.Translate.toString");
  });

  it("renders the source card with no inline transform", () => {
    renderCard();
    const card = screen.getByLabelText("Task 1");
    expect(card.getAttribute("style")).toBeNull();
  });
});
