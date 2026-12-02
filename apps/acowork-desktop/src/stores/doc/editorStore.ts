/**
 * useDocEditorStore — 当前打开文档的编辑状态。
 *
 * 乐观并发：保存必须携带上次读到的 `meta.version`（base_version）；
 * 服务端 version 不匹配 → 409 `version_conflict`，置 `conflict=true`
 * 引导用户「刷新后重试」（不静默覆盖他人/Agent 的修改）。
 *
 * 审核通过（approve）的合并内容由 ReviewQueue 经 `applyMergedUpdate`
 * 推入：编辑器无未保存修改时直接替换为新版本；有 dirty 修改时标记冲突
 * 让用户显式刷新（避免覆盖本地输入）。
 *
 * ⚠️ Selector 契约：同 pm store（稳定引用 + useMemo 派生）。
 */

import { create } from "zustand";
import * as docApi from "../../lib/doc-api";
import { log } from "../../lib/logger";
import type { DocRead } from "../../lib/doc-types";

/** 编辑模式：edit = Tiptap 富文本编辑；preview = 只读渲染。
 *  分栏（split）与 Markdown 源码引擎已下线（ADR-079 的双引擎收敛为一种）。
 *  打开文档一律落在 preview（阅读是主行为）；唯一例外是「新建文档」——
 *  `treeStore.createDoc` 打开后显式 `setMode("edit")`，空文档没有可读内容。 */
type EditorMode = "edit" | "preview";

interface DocEditorState {
  /** 当前打开的文档（null = 空状态） */
  doc: DocRead | null;
  /** 编辑缓冲（未保存输入） */
  content: string;
  dirty: boolean;
  saving: boolean;
  loading: boolean;
  mode: EditorMode;
  /** 409 版本冲突：他人已更新，需刷新 */
  conflict: boolean;
  saveError: string | null;
  /** 最近一次保存成功时间（toast 用） */
  lastSavedAt: string | null;
  /** dirty 时请求打开的文档（等待用户确认丢弃本地修改） */
  pendingOpenDocId: string | null;
  /**
   * dirty 时请求回首页 / 进库概览（与 pendingOpenDocId 互斥；确认对话框共用）。
   * 形状由 `docNav.DocPendingNav` 定义，这里用宽松对象避免 store↔view 循环依赖。
   */
  pendingNav:
    | { kind: "home" }
    | { kind: "library"; libraryId: string; name: string }
    | { kind: "folder"; dirId: string; name: string }
    | null;
  /**
   * 正在打开的文档 id：发起请求即写入，成功 / 失败 / 关闭都清空。
   *
   * 为什么不能只靠 `loading`：`openDoc` **不清空** `doc`（旧内容留在屏幕上，
   * 切换才不闪），所以「切到另一篇」和「重载当前这篇」在 `loading` 上长得
   * 一模一样。界面需要知道「是哪一篇正在打开」才能给出即时反馈 —— 左树把
   * 高亮搬到这一行、编辑器顶栏出进度条。没有这一位，切档全程零反馈。
   */
  openingDocId: string | null;

  /** 统一打开入口：同文档切回编辑；dirty 且不同文档 → 挂起待确认 */
  requestOpen: (docId: string) => Promise<"opened" | "blocked" | "failed">;
  openDoc: (docId: string) => Promise<boolean>;
  confirmPendingOpen: () => Promise<void>;
  cancelPendingOpen: () => void;
  setPendingNav: (
    nav:
      | { kind: "home" }
      | { kind: "library"; libraryId: string; name: string }
      | { kind: "folder"; dirId: string; name: string }
      | null,
  ) => void;
  clearPendingNav: () => void;
  /** 关闭当前文档 */
  closeDoc: () => void;
  setMode: (mode: EditorMode) => void;
  setContent: (content: string) => void;
  /** 保存：PUT base_version=当前版本；成功 version+1；409 → conflict */
  save: () => Promise<boolean>;
  /** 放弃本地修改，重拉服务端最新（409 引导） */
  reload: () => Promise<void>;
  /** 审核合并推送：外部更新当前文档（同 id 时生效） */
  applyMergedUpdate: (docId: string, content: string, newVersion: number) => void;
  /** 编辑框失焦/取消后清理 error */
  clearSaveError: () => void;
}

export const useDocEditorStore = create<DocEditorState>((set, get) => ({
  doc: null,
  content: "",
  dirty: false,
  saving: false,
  loading: false,
  mode: "preview",
  conflict: false,
  saveError: null,
  lastSavedAt: null,
  pendingOpenDocId: null,
  pendingNav: null,
  openingDocId: null,

  requestOpen: async (docId) => {
    const { doc, dirty } = get();
    // 已在编辑器中：保持用户当前的 edit/preview 选择，不因重复点击而切模式
    // （默认打开是 preview，点同一篇又跳回 edit 会让人以为点坏了）。
    if (doc?.meta.doc_id === docId) return "opened";
    if (dirty) {
      set({ pendingOpenDocId: docId, pendingNav: null });
      return "blocked";
    }
    return (await get().openDoc(docId)) ? "opened" : "failed";
  },

  openDoc: async (docId) => {
    // `doc` 故意不动：旧内容留在屏幕上，切档没有空白闪烁。代价是屏幕上没有
    // 任何「正在换」的信号，所以 `openingDocId` 必须和请求同时落下。
    set({
      loading: true,
      openingDocId: docId,
      saveError: null,
      conflict: false,
      pendingOpenDocId: null,
      pendingNav: null,
    });
    try {
      const read = await docApi.getDoc(docId);
      // 快速连点 A→B：B 已经接管 `openingDocId`，A 的响应即便后到也已过期，
      // 丢弃 —— 否则迟到的 A 会把屏幕顶回 A，还顺手熄灭 B 的进度条。
      if (get().openingDocId !== docId) return false;
      set({
        doc: read,
        content: read.content,
        dirty: false,
        loading: false,
        openingDocId: null,
        // 打开文档默认落在只读预览（阅读是主行为，编辑需显式进入）。
        // 新建文档这一例外由 treeStore.createDoc 负责切回 edit。
        mode: "preview",
        conflict: false,
        saveError: null,
        lastSavedAt: null,
        pendingOpenDocId: null,
        pendingNav: null,
      });
      return true;
    } catch (e) {
      if (get().openingDocId !== docId) return false;
      log.warn(`[doc:editor] openDoc ${docId} failed:`, e);
      set({
        loading: false,
        openingDocId: null,
        saveError: e instanceof Error ? e.message : String(e),
      });
      return false;
    }
  },

  confirmPendingOpen: async () => {
    const target = get().pendingOpenDocId;
    if (!target) return;
    await get().openDoc(target);
  },

  cancelPendingOpen: () => set({ pendingOpenDocId: null }),

  setPendingNav: (nav) => set({ pendingNav: nav, pendingOpenDocId: null }),
  clearPendingNav: () => set({ pendingNav: null }),

  closeDoc: () =>
    set({
      doc: null,
      content: "",
      dirty: false,
      loading: false,
      openingDocId: null,
      mode: "preview",
      conflict: false,
      saveError: null,
      pendingOpenDocId: null,
      pendingNav: null,
    }),

  setMode: (mode) => set({ mode }),
  setContent: (content) => set({ content, dirty: true, conflict: false }),

  save: async () => {
    const { doc, content } = get();
    if (!doc || get().saving) return false;
    const baseVersion = doc.meta.version;
    set({ saving: true, saveError: null });
    try {
      const meta = await docApi.updateDoc(doc.meta.doc_id, {
        base_version: baseVersion,
        content,
      });
      set((s) => ({
        saving: false,
        dirty: false,
        conflict: false,
        lastSavedAt: new Date().toISOString(),
        doc: s.doc ? { ...s.doc, meta, content } : s.doc,
      }));
      return true;
    } catch (e) {
      const err = e as { code?: string; status?: number; message?: string };
      const isConflict = err?.status === 409 || err?.code === "version_conflict";
      set({
        saving: false,
        conflict: isConflict,
        saveError: e instanceof Error ? e.message : String(e),
      });
      log.warn("[doc:editor] save failed:", e);
      return false;
    }
  },

  reload: async () => {
    const { doc } = get();
    if (!doc) return;
    try {
      const read = await docApi.getDoc(doc.meta.doc_id);
      set({
        doc: read,
        content: read.content,
        dirty: false,
        conflict: false,
        saveError: null,
      });
    } catch (e) {
      log.warn("[doc:editor] reload failed:", e);
      set({ saveError: e instanceof Error ? e.message : String(e) });
    }
  },

  applyMergedUpdate: (docId, content, newVersion) => {
    const { doc, dirty } = get();
    if (doc?.meta.doc_id !== docId) return;
    if (dirty) {
      // 本地有未保存修改：不覆盖，标记冲突让用户刷新（保留输入）
      set({ conflict: true, saveError: null });
      return;
    }
    set((s) => ({
      doc: s.doc
        ? {
            ...s.doc,
            content,
            meta: { ...s.doc.meta, version: newVersion, updated_at: new Date().toISOString() },
          }
        : s.doc,
      content,
      dirty: false,
      conflict: false,
      saveError: null,
    }));
  },

  clearSaveError: () => set({ saveError: null }),
}));
