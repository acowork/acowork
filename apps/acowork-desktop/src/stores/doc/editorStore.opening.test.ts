/**
 * useDocEditorStore — `openingDocId`（「正在打开哪一篇」）的回归测试。
 *
 * 历史缺陷：`openDoc` 故意不清空 `doc`（旧内容留屏，切档不闪），而界面原本
 * 唯一的加载信号是 `loading && !doc` —— 已有文档打开时这个条件永远不成立。
 * 从左侧文档树点另一篇的整个过程里，右栏保持上一篇文章、左树选中态不动、
 * 没有任何进行中信号，观感就是「卡住」。
 *
 * 所以 `openingDocId` 必须满足：请求发出的那一刻就有值（不是等响应回来）、
 * 成功 / 失败 / 关闭都回到 null，并且**晚到的过期响应不能把它顶掉**。
 */

import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => {
  interface InFlight {
    docId: string;
    resolve: (value: unknown) => void;
    reject: (err: unknown) => void;
  }
  let inFlight: InFlight[] = [];
  const take = (docId: string): InFlight => {
    const i = inFlight.findIndex((p) => p.docId === docId);
    if (i < 0) throw new Error(`no pending getDoc(${docId})`);
    return inFlight.splice(i, 1)[0]!;
  };
  return {
    reset() {
      inFlight = [];
    },
    getDoc(docId: string) {
      return new Promise((resolve, reject) => {
        inFlight.push({ docId, resolve, reject });
      });
    },
    settle(docId: string, read: unknown) {
      take(docId).resolve(read);
    },
    fail(docId: string, err: unknown) {
      take(docId).reject(err);
    },
    pendingIds() {
      return inFlight.map((p) => p.docId);
    },
  };
});

vi.mock("../../lib/doc-api", () => ({
  getProjectDocs: () => Promise.resolve({ library: null, projects: [] }),
  getWorkflowDocs: () => Promise.resolve({ library: null, workflows: [] }),
  getDoc: (docId: string) => mocks.getDoc(docId),
}));

vi.mock("../../lib/logger", () => ({
  log: { warn: () => {}, info: () => {}, debug: () => {}, error: () => {} },
}));

import { useDocEditorStore } from "./editorStore";
import type { DocRead } from "../../lib/doc-types";

function read(docId: string, content = "正文"): DocRead {
  return {
    meta: {
      doc_id: docId,
      name: docId,
      version: 1,
      created_at: "2026-01-01T00:00:00Z",
      updated_at: "2026-01-01T00:00:00Z",
      deleted: false,
    },
    content,
    path: `${docId}.md`,
  };
}

beforeEach(() => {
  mocks.reset();
  useDocEditorStore.setState({
    doc: null,
    content: "",
    dirty: false,
    saving: false,
    loading: false,
    openingDocId: null,
    mode: "edit",
    conflict: false,
    saveError: null,
    lastSavedAt: null,
    pendingOpenDocId: null,
    pendingNav: null,
    openTabIds: [],
    tabLabels: {},
    tabStash: {},
    activeTabId: null,
    pendingCloseTabId: null,
  });
});

describe("editorStore — openingDocId", () => {
  it("请求发出即置位，旧文档仍留在屏幕上（切档零空白）", async () => {
    useDocEditorStore.setState({ doc: read("doc-a") });

    const opening = useDocEditorStore.getState().openDoc("doc-b");
    // 关键断言：此刻响应还没回来，界面必须已经知道「doc-b 正在打开」。
    expect(useDocEditorStore.getState().openingDocId).toBe("doc-b");
    expect(useDocEditorStore.getState().loading).toBe(true);
    // 旧内容没有被清掉 —— 这就是它需要 `openingDocId` 补偿反馈的原因。
    expect(useDocEditorStore.getState().doc?.meta.doc_id).toBe("doc-a");

    mocks.settle("doc-b", read("doc-b"));
    await expect(opening).resolves.toBe(true);

    const s = useDocEditorStore.getState();
    expect(s.openingDocId).toBeNull();
    expect(s.loading).toBe(false);
    expect(s.doc?.meta.doc_id).toBe("doc-b");
  });

  it("失败时清空 openingDocId 并留下 saveError", async () => {
    useDocEditorStore.setState({ doc: read("doc-a") });

    const opening = useDocEditorStore.getState().openDoc("doc-b");
    mocks.fail("doc-b", new Error("doc service offline"));
    await expect(opening).resolves.toBe(false);

    const s = useDocEditorStore.getState();
    expect(s.openingDocId).toBeNull();
    expect(s.loading).toBe(false);
    expect(s.saveError).toBe("doc service offline");
    // 旧文档保留：失败不该把用户已经看到的内容也拿走。
    expect(s.doc?.meta.doc_id).toBe("doc-a");
  });

  it("快速连点 A→B：晚到的过期响应被丢弃，不把屏幕顶回上一篇", async () => {
    useDocEditorStore.setState({ doc: read("doc-a") });

    const first = useDocEditorStore.getState().openDoc("doc-b");
    const second = useDocEditorStore.getState().openDoc("doc-c");
    expect(mocks.pendingIds()).toEqual(["doc-b", "doc-c"]);
    expect(useDocEditorStore.getState().openingDocId).toBe("doc-c");

    mocks.settle("doc-c", read("doc-c"));
    await expect(second).resolves.toBe(true);
    expect(useDocEditorStore.getState().doc?.meta.doc_id).toBe("doc-c");

    // doc-b 的响应此刻才到：已过期，必须被丢弃（返回 false 且不改状态）。
    mocks.settle("doc-b", read("doc-b"));
    await expect(first).resolves.toBe(false);

    const s = useDocEditorStore.getState();
    expect(s.doc?.meta.doc_id).toBe("doc-c");
    expect(s.openingDocId).toBeNull();
    expect(s.loading).toBe(false);
  });

  it("closeDoc 清空 openingDocId", () => {
    void useDocEditorStore.getState().openDoc("doc-b");
    expect(useDocEditorStore.getState().openingDocId).toBe("doc-b");

    useDocEditorStore.getState().closeDoc();
    const s = useDocEditorStore.getState();
    expect(s.openingDocId).toBeNull();
    expect(s.doc).toBeNull();
  });

  it("打开文档默认落在 preview，且重复点同一篇不会把模式扳回 edit", async () => {
    const opening = useDocEditorStore.getState().openDoc("doc-b");
    mocks.settle("doc-b", read("doc-b"));
    await expect(opening).resolves.toBe(true);
    expect(useDocEditorStore.getState().mode).toBe("preview");

    useDocEditorStore.getState().setMode("edit");
    await expect(useDocEditorStore.getState().requestOpen("doc-b")).resolves.toBe("opened");
    // 用户自己切到 edit 后，重复点这一行应该什么都不改。
    expect(useDocEditorStore.getState().mode).toBe("edit");
  });
});