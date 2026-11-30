/**
 * DocEditor — 「正在打开另一篇」这一屏必须给出可见 / 可被读屏的信号。
 *
 * 回归点：切档案旧内容留屏是刻意的（零空白闪烁），代价是屏幕上原本**什么
 * 都不动**。这个测试钉住三件事：顶栏的进度条挂上了、有一句 `role="status"`
 * 的加载文案、旧正文此刻是 `inert`（不可点、不可聚焦）。
 */

import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";

const mocks = vi.hoisted(() => ({
  editorState: {
    doc: {
      meta: { doc_id: "doc-2", name: "v2 设计纪要", version: 2 },
      content: "# v2",
      path: "研发/v2.md",
    },
    content: "# v2",
    dirty: false,
    saving: false,
    loading: true,
    mode: "preview" as const,
    engine: "rich",
    conflict: false,
    saveError: null,
    pendingOpenDocId: null,
    /** 正在打开 doc-3：doc-2 还挂在屏幕上。 */
    openingDocId: "doc-3" as string | null,
    setMode: vi.fn(),
    setEngine: vi.fn(),
    setContent: vi.fn(),
    save: vi.fn(),
    reload: vi.fn(),
    confirmPendingOpen: vi.fn(),
    cancelPendingOpen: vi.fn(),
  },
  healthState: { healthy: true },
  agentState: { agents: {} },
  t: (key: string): string => (key === "common.loading" ? "加载中..." : key),
}));

vi.mock("../../stores/doc/editorStore", () => ({
  useDocEditorStore: (selector: (state: unknown) => unknown) => selector(mocks.editorState),
}));
vi.mock("../../stores/doc/healthStore", () => ({
  useDocHealthStore: (selector: (state: unknown) => unknown) => selector(mocks.healthState),
}));
vi.mock("../../stores/agentStore", () => ({
  useAgentStore: (selector: (state: unknown) => unknown) => selector(mocks.agentState),
}));
vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: mocks.t }),
}));
vi.mock("../../lib/monacoBootstrap", () => ({
  initMonaco: () => Promise.resolve(),
}));
vi.mock("./DocMarkdownView", () => ({
  DocMarkdownView: () => <div data-testid="markdown-view" />,
}));
vi.mock("../../components/common/ConfirmDialog", () => ({
  ConfirmDialog: () => null,
}));

import { DocEditor } from "./DocEditor";

describe("DocEditor — 正在打开另一篇文档时的加载信号", () => {
  it("顶栏有进度条 + 读屏文案，旧正文 inert", () => {
    mocks.editorState.openingDocId = "doc-3";
    const { container } = render(<DocEditor />);

    // 进度条的扫光层（globals.css `.doc-open-bar`）。
    expect(container.querySelector(".doc-open-bar")).not.toBeNull();
    // 读屏器唯一会念出来的加载信号（`aria-busy` 不发音）。
    expect(screen.getByRole("status").textContent).toContain("加载中");
    // 旧正文此刻不可点、不可聚焦。
    expect(container.querySelector("[inert]")).not.toBeNull();
  });

  it("没有在打开任何文档时：无进度条、无加载文案、正文可操作", () => {
    mocks.editorState.openingDocId = null;
    const { container } = render(<DocEditor />);

    expect(container.querySelector(".doc-open-bar")).toBeNull();
    expect(screen.queryByRole("status")).toBeNull();
    expect(container.querySelector("[inert]")).toBeNull();
    expect(screen.getByTestId("markdown-view")).toBeTruthy();
  });
});