/**
 * The live push must reach the row list readers see.
 *
 * `agents[agentId].sessions[]` is the only row shape the history dropdown and
 * its search filter read (`title`, `message_count`). Both fields also arrive
 * live — `session_config` (title) and `session_state` (message_count) — and
 * used to land ONLY in the `chatStore` overlay, which the tab reads first. So
 * a row still holding its persisted pre-title state rendered as "Untitled
 * session · 0 msg" while the same session's tab displayed the generated name.
 *
 * The contract asserted here:
 *   • a pushed title / count lands on the row (and the sidebar's derived
 *     `sessionTitle` when the row is `sessions[0]`),
 *   • a blank title never blanks an existing name (a retained publish with
 *     `title=` is "not generated yet", not "renamed to nothing"),
 *   • a push that repeats what the row already holds, or names a session the
 *     snapshot does not list, returns the state object unchanged — the
 *     identity-preserving rule, since these pushes are frequent.
 */

import { describe, it, expect, vi, beforeEach } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: () => Promise.reject(new Error("not used in this test")),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: () => Promise.resolve(() => {}),
}));

vi.mock("../lib/logger", () => ({
  log: { debug: () => {}, info: () => {}, warn: () => {}, error: () => {} },
  setLevel: () => {},
  getLevel: () => "off" as const,
}));

vi.mock("../lib/profileStore", () => ({
  loadAllProfiles: () => ({}),
  loadProfile: () => null,
  saveProfile: () => {},
  DEFAULT_PROFILE: {
    language: "zh-CN",
    timezone: "Asia/Shanghai",
    model_override: null,
    reasoning_effort: null,
    auto_approve_tools: [],
    yolo_mode: false,
  },
}));

import { useAgentStore } from "./agentStore";
import type { SessionInfo } from "../lib/types";

const AGENT = "c1f2a3b4-5d6e-4f70-8a9b-0c1d2e3f4a5b";
const SID = "20261130_160257_d549c6";
const OTHER = "20261130_153351_f092f4";

function makeSession(id: string, title: string | null, messageCount: number): SessionInfo {
  return {
    session_id: id,
    created_at: "2026-11-30T08:00:00Z",
    last_active_at: "2026-11-30T08:00:00Z",
    message_count: messageCount,
    title,
    can_write: true,
  };
}

/** The snapshot the desktop holds right after a session is created: the row
 *  exists, its title has not been generated yet, no message counted. */
function seed() {
  useAgentStore.setState({
    agents: {
      [AGENT]: {
        meta: null,
        profile: {},
        sessions: [makeSession(SID, null, 0), makeSession(OTHER, "旧会话", 12)],
        sessionTitle: null,
        pagination: { currentPage: 1, totalPages: 1, totalCount: 2, pageSize: 20 },
        isLoading: false,
      },
    },
  } as never);
}

const row = (id: string) =>
  useAgentStore.getState().agents[AGENT]?.sessions.find((s) => s.session_id === id);

beforeEach(seed);

describe("applyLiveSessionFacts", () => {
  it("writes a pushed title and message count onto the row", () => {
    useAgentStore.getState().applyLiveSessionFacts(AGENT, SID, { title: "已安装的app自动会dock" });
    expect(row(SID)?.title).toBe("已安装的app自动会dock");
    // sessions[0] is the newest session — the sidebar mirrors its title.
    expect(useAgentStore.getState().agents[AGENT]?.sessionTitle).toBe("已安装的app自动会dock");

    useAgentStore.getState().applyLiveSessionFacts(AGENT, SID, { messageCount: 10 });
    expect(row(SID)?.message_count).toBe(10);
  });

  it("does not blank an existing name when the push carries no title", () => {
    useAgentStore.getState().applyLiveSessionFacts(AGENT, SID, { title: "第一条消息" });
    useAgentStore.getState().applyLiveSessionFacts(AGENT, SID, { title: "   " });
    expect(row(SID)?.title).toBe("第一条消息");
  });

  it("leaves the state object untouched when nothing changed", () => {
    useAgentStore.getState().applyLiveSessionFacts(AGENT, SID, { title: "第一条消息", messageCount: 3 });
    const before = useAgentStore.getState();
    useAgentStore.getState().applyLiveSessionFacts(AGENT, SID, { title: "第一条消息", messageCount: 3 });
    expect(useAgentStore.getState().agents).toBe(before.agents);
  });

  it("is a no-op for a session the snapshot does not list", () => {
    const before = useAgentStore.getState();
    useAgentStore.getState().applyLiveSessionFacts(AGENT, "20260101_000000_aaaaaa", { title: "x" });
    expect(useAgentStore.getState().agents).toBe(before.agents);
    expect(useAgentStore.getState().agents[AGENT]?.sessions).toHaveLength(2);
  });

  it("does not disturb the sidebar title when a non-newest row is patched", () => {
    useAgentStore.getState().applyLiveSessionFacts(AGENT, OTHER, { title: "改名后的旧会话" });
    expect(row(OTHER)?.title).toBe("改名后的旧会话");
    expect(useAgentStore.getState().agents[AGENT]?.sessionTitle).toBe(null);
  });
});