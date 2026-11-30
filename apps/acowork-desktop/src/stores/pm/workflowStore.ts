/**
 * usePmWorkflowStore — workflow list + selection (peer of projectStore).
 *
 * Selector contract: return stable references only (same as projectStore).
 */

import { create } from "zustand";
import * as pmApi from "../../lib/pm-api";
import { log } from "../../lib/logger";
import type {
  CreateWorkflowInput,
  PmMemberKind,
  PmWorkflow,
  UpdateWorkflowInput,
} from "../../lib/pm-types";

export interface WorkflowCreateDraft {
  title: string;
  description?: string;
  members?: Array<{ instance_id: string; kind: PmMemberKind }>;
  ownerId?: string | null;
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
  /** Segment tab inside ProjectsView: projects | workflows */
  segment: "projects" | "workflows";

  setSegment: (segment: "projects" | "workflows") => void;
  openCreate: () => void;
  closeCreate: () => void;
  loadWorkflows: (opts?: { silent?: boolean }) => Promise<void>;
  selectWorkflow: (wid: string | null) => void;
  createWorkflow: (draft: WorkflowCreateDraft) => Promise<PmWorkflow | null>;
  updateWorkflowMeta: (wid: string, patch: UpdateWorkflowInput) => Promise<boolean>;
  addMember: (wid: string, instanceId: string, kind?: PmMemberKind) => Promise<boolean>;
  removeMember: (wid: string, instanceId: string) => Promise<boolean>;
  transferOwner: (wid: string, newOwner: string) => Promise<boolean>;
  deleteWorkflow: (wid: string) => Promise<boolean>;
  refreshCounts: () => Promise<void>;
  clear: () => void;
}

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
  segment: "projects",

  setSegment: (segment) => set({ segment }),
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
      const selectedId = get().selected?.id;
      const selected =
        workflows.find((w) => w.id === selectedId) ?? workflows[0] ?? null;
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
      set({ selected: null });
      return;
    }
    set({ selected: get().workflows.find((w) => w.id === wid) ?? null });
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
      creating: false,
    }));
    void get().refreshCounts();

    for (const m of draft.members ?? []) {
      try {
        await get().addMember(workflow.id, m.instance_id, m.kind);
      } catch (e) {
        log.warn("[pm:workflow] createWorkflow: addMember failed:", e);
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
      }
    }
    return get().workflows.find((w) => w.id === workflow.id) ?? workflow;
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
        const selected =
          s.selected?.id === wid ? (workflows[0] ?? null) : s.selected;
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
    }),
}));
