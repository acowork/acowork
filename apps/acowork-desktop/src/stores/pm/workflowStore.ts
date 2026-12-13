/**
 * usePmWorkflowStore — workflow list + selection (peer of projectStore).
 *
 * Selector contract: return stable references only (same as projectStore).
 */

import { create } from "zustand";
import * as pmApi from "../../lib/pm-api";
import { log } from "../../lib/logger";
import { withProjectIcon } from "../../lib/pm-icon-settings";
import type {
  CreateWorkflowInput,
  PmMemberKind,
  PmWorkflow,
  UpdateWorkflowInput,
} from "../../lib/pm-types";

export interface WorkflowCreateDraft {
  title: string;
  description?: string;
  /** 自定义图标：上传端点按工作流寻址，只能在工作流存在之后落盘。 */
  iconFile?: File | null;
  /** Builtin 字形 id（`LIBRARY_ICONS` key）；与 `iconFile` 互斥。 */
  iconBuiltinId?: string | null;
  members?: Array<{ instance_id: string; kind: PmMemberKind }>;
  ownerId?: string | null;
}

/** 创建结果：本体必然成功，附加步骤逐项报告哪些没落地。 */
export interface WorkflowCreateOutcome {
  workflow: PmWorkflow;
  warnings: Array<"icon" | "member" | "owner">;
}

interface PmWorkflowState {
  workflows: PmWorkflow[];
  selected: PmWorkflow | null;
  loading: boolean;
  error: string | null;
  errorStatus: number | null;
  updatedAt: number | null;
  counts: Record<string, { total: number; submitted: number }>;
  creating: boolean;
  /**
   * 右侧面板看谁：`projects` = 项目看板，`workflows` = 工作流画布。
   *
   * 以前叫 `segment`（"分段 tab"）—— 左侧是「项目 | 工作流」二选一的
   * 分段控件。现在左侧两组同屏（两条 banner），这条状态只剩一件事：
   * **右 pane 跟谁**。点哪一组的行就切到哪一组。
   */
  activePane: PmActivePane;
  /**
   * Workflow detail tab: edit canvas vs run canvas.
   * Dashboard "正在运行" opens into `run` so approve/docs are one hop away.
   */
  detailMode: "edit" | "run";

  setActivePane: (pane: PmActivePane) => void;
  setDetailMode: (mode: "edit" | "run") => void;
  openCreate: () => void;
  closeCreate: () => void;
  loadWorkflows: (opts?: { silent?: boolean }) => Promise<void>;
  selectWorkflow: (wid: string | null) => void;
  createWorkflow: (draft: WorkflowCreateDraft) => Promise<WorkflowCreateOutcome | null>;
  updateWorkflowMeta: (wid: string, patch: UpdateWorkflowInput) => Promise<boolean>;
  addMember: (wid: string, instanceId: string, kind?: PmMemberKind) => Promise<boolean>;
  removeMember: (wid: string, instanceId: string) => Promise<boolean>;
  transferOwner: (wid: string, newOwner: string) => Promise<boolean>;
  deleteWorkflow: (wid: string) => Promise<boolean>;
  refreshCounts: () => Promise<void>;
  clear: () => void;
}

/**
 * 右侧面板看谁。`dashboard` = 工作台（三张卡片：工作流 / 项目 / 待我审批）。
 *
 * 以前叫 `segment`（"分段 tab"）—— 左侧是「项目 | 工作流」二选一的
 * 分段控件。现在左侧两组同屏（两条 banner），这条状态只剩一件事：
 * **右 pane 跟谁**。点哪一组的行就切到哪一组。
 */
export type PmActivePane =
  | "projects"
  | "workflows"
  /** 工作台：工作流 / 项目 / 待我审批 三张卡片。 */
  | "dashboard";

const CACHE_MS = 30_000;

export const usePmWorkflowStore = create<PmWorkflowState>((set, get) => ({
  workflows: [],
  selected: null,
  loading: false,
  error: null,
  errorStatus: null,
  updatedAt: null,
  counts: {},
  creating: false,
  activePane: "projects",
  detailMode: "edit",

  setActivePane: (pane) => set({ activePane: pane }),
  setDetailMode: (mode) => set({ detailMode: mode }),
  openCreate: () => set({ creating: true }),
  closeCreate: () => set({ creating: false }),

  loadWorkflows: async ({ silent = false } = {}) => {
    if (!silent && get().updatedAt && Date.now() - get().updatedAt! < CACHE_MS) {
      return;
    }
    if (get().loading) return;
    set({ loading: !silent, error: null, errorStatus: null });
    try {
      const workflows = await pmApi.listWorkflows();
      // Keep prior selection if still present; otherwise stay on home (null).
      const selectedId = get().selected?.id;
      const selected = selectedId
        ? (workflows.find((w) => w.id === selectedId) ?? null)
        : null;
      set({
        workflows,
        selected,
        loading: false,
        error: null,
        errorStatus: null,
        updatedAt: Date.now(),
      });
      void get().refreshCounts();
    } catch (e) {
      set({
        loading: false,
        error: e instanceof Error ? e.message : String(e),
        errorStatus: e instanceof pmApi.PmApiError ? e.status : null,
      });
      log.warn("[pm:workflow] loadWorkflows failed:", e);
    }
  },

  selectWorkflow: (wid) => {
    if (!wid) {
      set({ selected: null, detailMode: "edit" });
      return;
    }
    // Paint from cache immediately, then pull the server row. Agent MCP
    // canvas edits (add_node / set_definition) update SQLite without any
    // Desktop invalidation — without this refetch the open pane keeps the
    // empty definition from the last list load until process restart.
    const cached = get().workflows.find((w) => w.id === wid) ?? null;
    set({ selected: cached });
    void (async () => {
      try {
        const fresh = await pmApi.getWorkflow(wid);
        set((s) => {
          if (s.selected?.id !== wid) return s;
          return {
            workflows: s.workflows.map((w) => (w.id === wid ? fresh : w)),
            selected: fresh,
          };
        });
      } catch (e) {
        log.warn("[pm:workflow] selectWorkflow refresh failed:", e);
      }
    })();
  },

  createWorkflow: async (draft) => {
    let workflow: PmWorkflow;
    try {
      const input: CreateWorkflowInput = {
        title: draft.title,
        description: draft.description ?? "",
      };
      workflow = await pmApi.createWorkflow(input);
    } catch (e) {
      log.warn("[pm:workflow] createWorkflow failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      return null;
    }
    set((s) => ({
      workflows: [...s.workflows, workflow],
      selected: workflow,
      updatedAt: Date.now(),
      // `creating` is NOT cleared here: the create dialog is still running
      // the icon upload / member invites, and it closes itself (via
      // `closeCreate`) once it is done. Same contract as `projectStore` —
      // the store owns the list, the dialog owns the box.
    }));
    void get().refreshCounts();

    // 图标：上传端点按工作流寻址，工作流落地后才能落盘；PATCH 对
    // metadata 是整体替换，所以必须带上旧字段（`withProjectIcon`）。
    const warnings: WorkflowCreateOutcome["warnings"] = [];
    const warn = (w: WorkflowCreateOutcome["warnings"][number]) => {
      if (!warnings.includes(w)) warnings.push(w);
    };

    if (draft.iconFile) {
      try {
        const asset = await pmApi.uploadWorkflowIcon(workflow.id, draft.iconFile);
        const ok = await get().updateWorkflowMeta(workflow.id, {
          metadata: withProjectIcon(workflow.metadata, {
            kind: "custom",
            path: asset.relative_path,
          }),
        });
        if (!ok) warn("icon");
      } catch (e) {
        log.warn("[pm:workflow] createWorkflow: icon upload failed:", e);
        warn("icon");
      }
    } else if (draft.iconBuiltinId) {
      const ok = await get().updateWorkflowMeta(workflow.id, {
        metadata: withProjectIcon(workflow.metadata, {
          kind: "builtin",
          id: draft.iconBuiltinId,
        }),
      });
      if (!ok) warn("icon");
    }

    for (const m of draft.members ?? []) {
      try {
        await get().addMember(workflow.id, m.instance_id, m.kind);
      } catch (e) {
        log.warn("[pm:workflow] createWorkflow: addMember failed:", e);
        warn("member");
      }
    }
    const ownerId = draft.ownerId;
    if (ownerId && ownerId !== workflow.created_by) {
      try {
        const current = get().workflows.find((w) => w.id === workflow.id);
        if (!current?.members.some((m) => m.instance_id === ownerId)) {
          await get().addMember(workflow.id, ownerId, "user");
        }
        await get().transferOwner(workflow.id, ownerId);
      } catch (e) {
        log.warn("[pm:workflow] createWorkflow: transferOwner failed:", e);
        warn("owner");
      }
    }
    const created = get().workflows.find((w) => w.id === workflow.id) ?? workflow;
    return { workflow: created, warnings };
  },

  updateWorkflowMeta: async (wid, patch) => {
    try {
      const updated = await pmApi.updateWorkflow(wid, patch);
      set((s) => ({
        workflows: s.workflows.map((w) => (w.id === wid ? updated : w)),
        selected: s.selected?.id === wid ? updated : s.selected,
        updatedAt: Date.now(),
      }));
      return true;
    } catch (e) {
      log.warn("[pm:workflow] updateWorkflowMeta failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      return false;
    }
  },

  addMember: async (wid, instanceId, kind) => {
    try {
      const updated = await pmApi.addWorkflowMember(wid, {
        instance_id: instanceId,
        ...(kind ? { kind } : {}),
      });
      set((s) => ({
        workflows: s.workflows.map((w) => (w.id === wid ? updated : w)),
        selected: s.selected?.id === wid ? updated : s.selected,
      }));
      return true;
    } catch (e) {
      log.warn("[pm:workflow] addMember failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      // re-throw：MemberManagerSection maps PmApiError.code to localized copy
      throw e;
    }
  },

  removeMember: async (wid, instanceId) => {
    try {
      const updated = await pmApi.removeWorkflowMember(wid, instanceId);
      set((s) => ({
        workflows: s.workflows.map((w) => (w.id === wid ? updated : w)),
        selected: s.selected?.id === wid ? updated : s.selected,
      }));
      return true;
    } catch (e) {
      log.warn("[pm:workflow] removeMember failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      throw e;
    }
  },

  transferOwner: async (wid, newOwner) => {
    try {
      const updated = await pmApi.transferWorkflowOwner(wid, newOwner);
      set((s) => ({
        workflows: s.workflows.map((w) => (w.id === wid ? updated : w)),
        selected: s.selected?.id === wid ? updated : s.selected,
      }));
      return true;
    } catch (e) {
      log.warn("[pm:workflow] transferOwner failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      throw e;
    }
  },

  deleteWorkflow: async (wid) => {
    try {
      await pmApi.deleteWorkflow(wid);
      set((s) => {
        const workflows = s.workflows.filter((w) => w.id !== wid);
        // Deleting the focused workflow returns to Workflows home (null).
        const selected = s.selected?.id === wid ? null : s.selected;
        return { workflows, selected, updatedAt: Date.now() };
      });
      void get().refreshCounts();
      return true;
    } catch (e) {
      log.warn("[pm:workflow] deleteWorkflow failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      return false;
    }
  },

  refreshCounts: async () => {
    try {
      const rows = await pmApi.listWorkflowCounts();
      const counts: Record<string, { total: number; submitted: number }> = {};
      for (const r of rows) {
        counts[r.workflow_id] = { total: r.total, submitted: r.submitted };
      }
      set({ counts });
    } catch (e) {
      log.warn("[pm:workflow] refreshCounts failed:", e);
    }
  },

  clear: () =>
    set({
      workflows: [],
      selected: null,
      loading: false,
      error: null,
      errorStatus: null,
      updatedAt: null,
      counts: {},
      creating: false,
      detailMode: "edit",
    }),
}));
