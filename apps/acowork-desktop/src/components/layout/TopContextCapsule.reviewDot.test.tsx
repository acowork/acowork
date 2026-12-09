/**
 * Clicking the bot capsule while it wears the review dot must land the
 * agent-panels dialog ON the page the dot belongs to.
 *
 * The dot says "a card is waiting for your decision"; opening on the
 * remembered page (say Status) and leaving the user to find the dot themselves
 * is the extra click this pins out. The decision is made in the capsule, not
 * in the dialog: the capsule already holds the count, while the dialog only
 * starts fetching one after it mounts — deciding there would open on the
 * remembered page and snap to Tasks a round trip later.
 *
 * The chat surface itself is not reachable here (Gateway / Tauri), so this
 * file only pins the click → store transition.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { TopContextCapsule } from "./TopContextCapsule";
import { useAgentStore, type AgentStorage } from "../../stores/agentStore";
import { useLayoutStore } from "../../stores/layoutStore";
import type { AgentInfo } from "../../lib/types";

vi.mock("../../lib/pm-api", () => ({
  PM_TASKS_REVIEWED: "acowork:pm-tasks-reviewed",
  listPendingReviews: vi.fn(async () => [] as Array<{ assignee: string; status: string }>),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: () => Promise.resolve(() => {}),
}));
vi.mock("../common/AgentAvatar", () => ({
  AgentAvatar: () => <span data-testid="avatar" />,
}));

import * as pmApi from "../../lib/pm-api";

const AGENT = "agent-1";

const meta: AgentInfo = {
  agent_id: AGENT,
  instance_id: AGENT,
  node_id: "n1",
  name: "Ponytail.Rel",
  running: true,
  installed: true,
};
const storage: AgentStorage = {
  meta,
  profile: {},
  sessions: [],
  sessionTitle: null,
  pagination: { currentPage: 1, totalPages: 1, totalCount: 0, pageSize: 20 },
  isLoading: false,
  accessDenied: false,
};

const pendingTask = { assignee: AGENT, status: "submitted" };

beforeEach(() => {
  vi.mocked(pmApi.listPendingReviews).mockResolvedValue([]);
  useAgentStore.setState({ selectedAgentId: AGENT, agents: { [AGENT]: storage } });
  // A remembered page that is NOT Tasks — the case the request is about.
  useLayoutStore.setState({ panelsDialogOpen: false, activePanelTab: "status" });
});
afterEach(cleanup);

const capsule = () => screen.getByTestId("top-context-capsule");

describe("TopContextCapsule review dot", () => {
  it("opens the dialog on Tasks when the capsule wears the dot", async () => {
    vi.mocked(pmApi.listPendingReviews).mockResolvedValue([pendingTask]);
    render(<TopContextCapsule view="chat" />);

    await waitFor(() => expect(screen.getByTestId("top-capsule-review-dot")).toBeTruthy());
    fireEvent.click(capsule());

    expect(useLayoutStore.getState().panelsDialogOpen).toBe(true);
    expect(useLayoutStore.getState().activePanelTab).toBe("tasks");
  });

  it("leaves the remembered page alone when there is nothing to review", async () => {
    render(<TopContextCapsule view="chat" />);

    // Let the count resolve BEFORE the click: a pending promise settling
    // after it is a state update outside act(), not the behaviour under test.
    await waitFor(() => expect(pmApi.listPendingReviews).toHaveBeenCalled());
    // No dot: the count resolved to zero, so opening is a plain open.
    fireEvent.click(capsule());

    expect(useLayoutStore.getState().panelsDialogOpen).toBe(true);
    expect(useLayoutStore.getState().activePanelTab).toBe("status");
  });
});