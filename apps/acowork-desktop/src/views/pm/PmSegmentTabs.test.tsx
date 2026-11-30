/**
 * PmSegmentTabs — 项目 / 工作流分段（左侧列表胶囊顶部）。
 *
 * 两件事是这张卡回归的锚点，也是本文件存在的理由：
 *   1. 文案必须来自 locale —— 它们曾经硬编码中文，切到任何语言都还是「项目」；
 *   2. 选中态必须穿上列表行的选中色（`accent-strong`）。原来的
 *      `bg-surface` 在 `nav-surface` 上只亮一档，读不出「选中」。
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import i18n from "../../i18n";

const mocks = vi.hoisted(() => ({
  segment: "projects" as "projects" | "workflows",
  setSegment: vi.fn<(s: "projects" | "workflows") => void>(),
}));

vi.mock("../../stores/pm/workflowStore", () => ({
  usePmWorkflowStore: (select: (state: typeof mocks) => unknown) => select(mocks),
}));

import { PmSegmentTabs } from "./PmSegmentTabs";

beforeEach(() => {
  mocks.segment = "projects";
  mocks.setSegment.mockReset();
});

describe("PmSegmentTabs", () => {
  it("reads its labels from the locale files, not from a literal", async () => {
    await i18n.changeLanguage("en");
    const { unmount } = render(<PmSegmentTabs />);
    expect(screen.getByRole("tab", { name: "Projects" })).toBeTruthy();
    expect(screen.getByRole("tab", { name: "Workflows" })).toBeTruthy();
    unmount();

    await i18n.changeLanguage("ja");
    const ja = render(<PmSegmentTabs />);
    expect(screen.getByRole("tab", { name: "プロジェクト" })).toBeTruthy();
    expect(screen.getByRole("tab", { name: "ワークフロー" })).toBeTruthy();
    ja.unmount();

    await i18n.changeLanguage("zh-CN");
  });

  it("paints the active tab with the list-row selection colour", () => {
    render(<PmSegmentTabs />);
    expect(screen.getByRole("tab", { name: "项目" }).className).toContain("bg-accent-strong");
    expect(screen.getByRole("tab", { name: "工作流" }).className).not.toContain(
      "bg-accent-strong",
    );
  });

  it("switches the segment on click", () => {
    render(<PmSegmentTabs />);
    fireEvent.click(screen.getByRole("tab", { name: "工作流" }));
    expect(mocks.setSegment).toHaveBeenCalledWith("workflows");
  });
});