/**
 * The title bar's centre capsule.
 *
 * What this pins: the capsule names whatever the middle pane is showing —
 * the selected bot (face + name), the selected group (group glyph + name),
 * or the section being browsed (its icon + its word). The wiring mistakes it
 * guards against are the silent ones: a capsule that keeps saying "Chat"
 * because the agent selection is read from the wrong slice of the store, a
 * Projects view that shows the Workflows word (they share one NavView — the
 * pane decides), and a Docs/Apps view that renders no capsule at all.
 */
import { describe, expect, it, beforeEach, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import { TopContextCapsule } from "./TopContextCapsule";
import { useAgentStore } from "../../stores/agentStore";
import { useProjectGroupStore } from "../../stores/projectGroupStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { useAuthStore } from "../../stores/authStore";

// The avatar's custom-image path fetches bytes; the capsule only needs the
// deterministic fallback in tests.
vi.mock("../common/AgentAvatar", () => ({
  AgentAvatar: ({ displayName }: { displayName?: string }) => (
    <span data-testid="capsule-avatar" aria-label={displayName} />
  ),
}));

const capsule = () => screen.getByTestId("top-context-capsule");

describe("TopContextCapsule", () => {
  beforeEach(() => {
    useAgentStore.setState({ agents: {}, selectedAgentId: null });
    useProjectGroupStore.setState({ groups: [], dms: [], activeGroupId: null });
    usePmWorkflowStore.setState({ activePane: "projects" });
  });

  it("names the selected bot with its avatar and name", () => {
    useAgentStore.setState({
      selectedAgentId: "agent-1",
      agents: {
        "agent-1": {
          meta: { name: "Ponytail.Rel" },
          sessions: [],
        } as never,
      },
    });
    render(<TopContextCapsule view="chat" />);
    expect(capsule().textContent).toContain("Ponytail.Rel");
    expect(screen.getByTestId("capsule-avatar").getAttribute("aria-label")).toBe(
      "Ponytail.Rel",
    );
  });

  it("names the selected group and shows the composite member grid", () => {
    useProjectGroupStore.setState({
      activeGroupId: "g1",
      groups: [
        {
          session_id: "g1",
          kind: "user_group",
          title: "Team",
          created_at: 0,
          last_active_at: 0,
          message_count: 0,
          participants: [{ id: "agent-1", identity: "agent" }],
        },
      ] as never,
    });
    render(<TopContextCapsule view="chat" />);
    expect(capsule().textContent).toContain("Team");
    // The group's face is the member grid, not a generic glyph: it is a square
    // box sized to the avatar slot (24px) inside the pill.
    const grid = capsule().querySelector("div[aria-hidden]");
    expect(grid?.getAttribute("style")).toContain("24px");
  });

  it("shows the peer's own face and name for a 1:1 DM", () => {
    useAgentStore.setState({
      selectedAgentId: null,
      agents: {
        "agent-1": { meta: { name: "Ponytail.Rel" }, sessions: [] } as never,
      },
    });
    useAuthStore.setState({ account: { user_id: "me" } as never });
    useProjectGroupStore.setState({
      activeGroupId: "dm1",
      dms: [
        {
          session_id: "dm1",
          kind: "user_user",
          title: "",
          created_at: 0,
          last_active_at: 0,
          message_count: 0,
          participants: [
            { id: "me", identity: "human" },
            { id: "agent-1", identity: "agent" },
          ],
        },
      ] as never,
    });
    render(<TopContextCapsule view="chat" />);
    expect(capsule().textContent).toContain("Ponytail.Rel");
    // The peer's own face (a single avatar), not the group's member grid.
    expect(screen.getByTestId("capsule-avatar").getAttribute("aria-label")).toBe(
      "Ponytail.Rel",
    );
    expect(capsule().querySelector("div[aria-hidden]")).toBeNull();
  });

  it("separates Projects from Workflows by the pm pane", () => {
    usePmWorkflowStore.setState({ activePane: "projects" });
    const { unmount } = render(<TopContextCapsule view="projects" />);
    expect(capsule().textContent).toContain("Projects");
    unmount();

    usePmWorkflowStore.setState({ activePane: "workflows" });
    render(<TopContextCapsule view="projects" />);
    expect(capsule().textContent).toContain("Workflows");
  });

  it("names the Docs and Apps sections", () => {
    const { unmount } = render(<TopContextCapsule view="docs" />);
    expect(capsule().textContent).toContain("Docs");
    unmount();

    render(<TopContextCapsule view="extensions" />);
    expect(capsule().textContent).toContain("Apps");
  });

  it("renders nothing in a view with no middle pane", () => {
    const { container } = render(<TopContextCapsule view="settings" />);
    expect(container.querySelector('[data-testid="top-context-capsule"]')).toBeNull();
  });
});
