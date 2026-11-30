import { create } from "zustand";
import type {
  SkillListEntry,
  SkillDetailResponse,
  SkillExecutionHistoryResponse,
} from "../lib/types";
import { getGatewayUrl } from "../lib/config";
import { log } from "../lib/logger";
import { with503Retry } from "../lib/httpRetry";

interface SkillStore {
  skills: SkillListEntry[];
  total: number;
  selectedSkillName: string | null;
  selectedSkillDetail: SkillDetailResponse | null;
  executionHistory: SkillExecutionHistoryResponse | null;
  /** Currently active skill for chat command injection */
  activeSkill: SkillListEntry | null;

  loading: boolean;
  error: string | null;

  // Actions
  fetchSkills: (agentId: string) => Promise<void>;
  selectSkill: (agentId: string, skillName: string) => Promise<void>;
  fetchExecutionHistory: (agentId: string, skillName: string, page?: number) => Promise<void>;
  importSkill: (agentId: string, file: File) => Promise<{ success: boolean; skillName?: string; message?: string }>;
  clearSkills: () => void;
  deselectSkill: () => void;
  setActiveSkill: (skill: SkillListEntry | null) => void;
  clearActiveSkill: () => void;
}

/// The three fields that together *are* "a skill is open". Spelled once, so
/// every path that closes the selection clears the whole triple — a half-cleared
/// selection is how a detail page outlives the row it belongs to.
const NO_SELECTION = {
  selectedSkillName: null,
  selectedSkillDetail: null,
  executionHistory: null,
} as const;

export const useSkillStore = create<SkillStore>((set, get) => ({
  skills: [],
  total: 0,
  selectedSkillName: null,
  selectedSkillDetail: null,
  executionHistory: null,
  activeSkill: null,
  loading: false,
  error: null,

  fetchSkills: async (agentId) => {
    set({ loading: true, error: null });
    try {
      // Bug B v3: 503 while the Runtime's HTTP endpoint is still being
      // discovered. The skill list is read-only, so a retry is free of
      // side effects and rides out the boot window transparently.
      const res = await with503Retry(
        () => fetch(`${getGatewayUrl()}/api/agents/${agentId}/skills?page=1&size=100`),
        { tag: `SkillStore.fetchSkills(${agentId})`, logger: log },
      );
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const data = await res.json();
      const skills: SkillListEntry[] = data.skills;
      // The list and the selection are reconciled in one write. A skill can
      // disappear between two reads — `self_evolve uninstall_skill` lands
      // inside the Runtime, an import can be rolled back — and if the open
      // detail page learned about it one render later, it would briefly show
      // a skill the list no longer has. Closing it here means no surface ever
      // observes that pair.
      set((state) => ({
        skills,
        total: data.total,
        loading: false,
        ...(state.selectedSkillName === null ||
        skills.some((s) => s.name === state.selectedSkillName)
          ? {}
          : NO_SELECTION),
      }));
    } catch (e) {
      set({ loading: false, error: e instanceof Error ? e.message : "Unknown error" });
    }
  },

  selectSkill: async (agentId, skillName) => {
    set({ selectedSkillName: skillName, selectedSkillDetail: null, executionHistory: null });
    try {
      const res = await with503Retry(
        () =>
          fetch(
            `${getGatewayUrl()}/api/agents/${agentId}/skills/${encodeURIComponent(skillName)}`,
          ),
        { tag: `SkillStore.selectSkill(${agentId}/${skillName})`, logger: log },
      );
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const detail: SkillDetailResponse = await res.json();
      set({ selectedSkillDetail: detail });
    } catch (e) {
      set({ error: e instanceof Error ? e.message : "Failed to load skill detail" });
    }
  },

  fetchExecutionHistory: async (agentId, skillName, page = 1) => {
    try {
      const res = await with503Retry(
        () =>
          fetch(
            `${getGatewayUrl()}/api/agents/${agentId}/skills/${encodeURIComponent(skillName)}/history?page=${page}&size=50`,
          ),
        { tag: `SkillStore.fetchExecutionHistory(${agentId}/${skillName})`, logger: log },
      );
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const data: SkillExecutionHistoryResponse = await res.json();
      set({ executionHistory: data });
    } catch (e) {
      log.error("Failed to fetch skill history:", e);
    }
  },

  importSkill: async (agentId, file) => {
    try {
      const formData = new FormData();
      formData.append("package", file);

      const res = await fetch(`${getGatewayUrl()}/api/agents/${agentId}/skills/import`, {
        method: "POST",
        body: formData,
      });
      const data = await res.json();
      if (!res.ok) {
        return { success: false, message: data.message || `HTTP ${res.status}` };
      }
      // Refresh skill list after successful import
      await get().fetchSkills(agentId);
      return { success: true, skillName: data.skill_name, message: data.message };
    } catch (e) {
      return { success: false, message: e instanceof Error ? e.message : "Unknown error" };
    }
  },

  clearSkills: () =>
    set({
      skills: [],
      total: 0,
      ...NO_SELECTION,
      activeSkill: null,
      error: null,
    }),

  deselectSkill: () => set(NO_SELECTION),

  setActiveSkill: (skill) => set({ activeSkill: skill }),
  clearActiveSkill: () => set({ activeSkill: null }),
}));
