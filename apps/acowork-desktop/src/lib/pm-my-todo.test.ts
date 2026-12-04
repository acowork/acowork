/**
 * 「我的待办」两个派生的自检：认人（分配 scope）与认容器（卡片来源徽章）。
 * 用断言而不是测试框架也是够的 —— 逻辑就两行判断，坏掉的话这两句先红。
 */
import { describe, expect, it } from "vitest";
import { LOCAL_ACTOR, myTodoAssignee, taskOrigin, todoTaskKind } from "./pm-my-todo";

describe("myTodoAssignee", () => {
  it("登录后用账号 id（= task.assignee 里的 instance id）", () => {
    expect(myTodoAssignee("babea202-6daf-48ae-9a64-a7db095ce9f9")).toBe(
      "babea202-6daf-48ae-9a64-a7db095ce9f9",
    );
  });

  it("local 模式没有账号 → human 哨兵", () => {
    expect(myTodoAssignee(null)).toBe(LOCAL_ACTOR);
    expect(myTodoAssignee(undefined)).toBe(LOCAL_ACTOR);
  });
});

describe("todoTaskKind", () => {
  it("有 workflow_id 就是工作流节点任务，没有就是项目任务", () => {
    expect(todoTaskKind({ workflow_id: "w-1" })).toBe("workflow");
    expect(todoTaskKind({ workflow_id: null })).toBe("project");
    expect(todoTaskKind({})).toBe("project");
  });
});

describe("taskOrigin", () => {
  const projects = [{ id: "p-1", title: "ACowork" }];
  const workflows = [{ id: "w-1", title: "发布流程" }];

  it("工作流节点任务认 workflow_id，而不是空的项目", () => {
    const origin = taskOrigin(
      { project_id: null, workflow_id: "w-1" },
      projects,
      workflows,
    );
    expect(origin).toEqual({ kind: "workflow", label: "发布流程" });
  });

  it("项目任务认 project_id", () => {
    const origin = taskOrigin({ project_id: "p-1", workflow_id: null }, projects, workflows);
    expect(origin).toEqual({ kind: "project", label: "ACowork" });
  });

  it("容器查不到就返回 null（不画 UUID 徽章）", () => {
    expect(taskOrigin({ project_id: "p-404" }, projects, workflows)).toBeNull();
    expect(taskOrigin({ project_id: null, workflow_id: "w-404" }, projects, workflows)).toBeNull();
  });
});