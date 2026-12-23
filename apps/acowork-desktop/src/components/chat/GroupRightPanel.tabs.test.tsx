/**
 * 群聊右侧槽位按群类型给不同的 tab 集：项目群 setup | docs | tasks、自建群
 * setup | docs、私聊只有 docs。三份正文各自的实现不在这一层，这里只钉「哪一类
 * 群看到哪几个 tab」—— 多给一个没有内容的页，比少给一个更难发现。
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

const mocks = vi.hoisted(() => ({
  activeGroupId: "s-1",
  groupKind: "project_group" as string,
  projectId: "p-1" as string | null,
  reviews: 0,
}));

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

vi.mock("../../stores/projectGroupStore", () => ({
  useProjectGroupStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({
      activeGroupId: mocks.activeGroupId,
      groups: [{ session_id: "s-1", kind: mocks.groupKind }],
      dms: [{ session_id: "s-1", kind: "user_user" }],
    }),
  useActiveGroupProjectId: () => mocks.projectId,
  isWorkflowGroupId: (id?: string | null) => !!id?.startsWith("w-"),
}));

vi.mock("../layout/usePendingReviewCount", () => ({
  usePendingReviewCount: () => mocks.reviews,
}));

vi.mock("./GroupMembersPanel", () => ({ GroupMembersPanel: () => <div>members</div> }));
vi.mock("./GroupTasksPanel", () => ({ GroupTasksPanel: () => <div>tasks</div> }));
vi.mock("./GroupWorkflowPanel", () => ({ GroupWorkflowPanel: () => <div>workflows</div> }));
vi.mock("../../views/doc/DocTreeSidebar", () => ({
  DocTreeSidebar: () => <div>docs</div>,
}));

import { GroupRightPanel } from "./GroupRightPanel";

const tabs = () =>
  screen
    .queryAllByRole("tab")
    .map((el) => el.getAttribute("data-testid"))
    .filter(Boolean);

beforeEach(() => {
  cleanup();
  mocks.groupKind = "project_group";
  mocks.projectId = "p-1";
  mocks.reviews = 0;
});

describe("GroupRightPanel tabs", () => {
  it("gives a project group setup | docs | tasks", () => {
    render(<GroupRightPanel width={320} />);
    expect(tabs()).toEqual(["group-tab-setup", "group-tab-docs", "group-tab-tasks"]);
  });

  it("gives a workflow group setup | docs | workflows (no task surface)", () => {
    mocks.projectId = "w-1";
    render(<GroupRightPanel width={320} />);
    expect(tabs()).toEqual(["group-tab-setup", "group-tab-docs", "group-tab-workflows"]);
  });

  it("gives a user group setup | docs (no project → no task surface)", () => {
    mocks.groupKind = "user_group";
    render(<GroupRightPanel width={320} />);
    expect(tabs()).toEqual(["group-tab-setup", "group-tab-docs"]);
  });

  it("gives a DM docs only, with no capsule to switch", () => {
    mocks.groupKind = "user_user";
    render(<GroupRightPanel width={320} />);
    expect(tabs()).toEqual([]);
    expect(screen.getByText("docs")).toBeTruthy();
  });

  it("opens on this group's own work, not on the low-traffic 群信息 page", () => {
    // project group → its task board
    render(<GroupRightPanel width={320} />);
    expect(screen.getByText("tasks")).toBeTruthy();
    cleanup();

    // workflow group → the run that is going on
    mocks.projectId = "w-1";
    render(<GroupRightPanel width={320} />);
    expect(screen.getByText("workflows")).toBeTruthy();
    cleanup();

    // user group → docs
    mocks.groupKind = "user_group";
    render(<GroupRightPanel width={320} />);
    expect(screen.getByText("docs")).toBeTruthy();
  });

  it("puts the pending-review dot on the tasks tab until that tab is on screen", () => {
    mocks.reviews = 2;
    render(<GroupRightPanel width={320} />);
    // It opens ON tasks, where the dot would be redundant…
    expect(screen.queryByTestId("group-tasks-review-dot")).toBeNull();
    // …and shows up as soon as the reader is on another tab.
    fireEvent.click(screen.getByTestId("group-tab-docs"));
    expect(screen.getByTestId("group-tasks-review-dot")).toBeTruthy();
  });

  it("squeezes the strip to icons instead of clipping it when the pane is narrow", () => {
    // The pane floors at MIN_RIGHT_WIDTH (200px) but three labelled pills need
    // ~300px: the strip is a container, and every label is hidden until the
    // container clears 320px (the tab keeps its text as the title).
    render(<GroupRightPanel width={200} />);
    expect(screen.getByRole("tablist").parentElement?.className).toContain("@container");
    for (const tab of screen.getAllByRole("tab")) {
      expect(tab.getAttribute("title")).toBeTruthy();
      expect(tab.querySelector("span > span")?.className).toBe(
        "hidden truncate @min-[320px]:inline-block",
      );
    }
  });
});
