/**
 * GroupMembersPanel (project path) — ADR-135 retired the per-group chat.md
 * card (chat identity is the bot's chat subagent). These pins keep the card
 * from coming back on the project channel surface.
 *
 * The stores are the real ones, seeded through `setState` (no network): the
 * group row (a `project_group`), the PM project behind it, and the logged-in
 * account.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, act, waitFor } from "@testing-library/react";

vi.mock("../../lib/config", () => ({ getGatewayUrl: () => "http://gw.test" }));
vi.mock("../../lib/auth-api", () => ({ fetchDirectory: vi.fn(async () => []) }));

import { GroupMembersPanel } from "./GroupMembersPanel";
import { useAuthStore } from "../../stores/authStore";
import { useProjectGroupStore } from "../../stores/projectGroupStore";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import type { PmProject } from "../../lib/pm-types";
import type { ChatSessionInfo } from "../../stores/chatSessionStore";

const ME = "u-me";
const OWNER = "u-owner";

const project = {
  id: "p-1",
  title: "Proj",
  description: "",
  status: "active",
  created_by: OWNER,
  owner_id: null,
  created_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
  metadata: {},
  members: [{ instance_id: ME, kind: "user", added_at: "2026-01-01T00:00:00Z" }],
} as unknown as PmProject;

const group = {
  session_id: "pg-1",
  kind: "project_group",
  title: "Proj channel",
  project_id: "p-1",
  created_at: 0,
  last_active_at: 0,
  message_count: 0,
  participants: [{ id: ME }],
} as unknown as ChatSessionInfo;

function loginAs(userId: string, role: "user" | "admin" = "user") {
  useAuthStore.setState({
    accountState: "ready",
    status: "logged_in",
    accessToken: "token",
    account: {
      user_id: userId,
      username: userId,
      display_name: userId,
      role,
      language: "en",
      timezone: "UTC",
      created_at: "",
      updated_at: "",
    },
  } as never);
}

beforeEach(() => {
  // The panel mounts cards that fetch over HTTP — stub the transport.
  vi.stubGlobal(
    "fetch",
    vi.fn(async () => ({
      ok: true,
      status: 200,
      json: async () => ({ content: "Prompt.", is_default: true, editable: true }),
    })),
  );
  useProjectGroupStore.setState({ groups: [group], activeGroupId: "pg-1" } as never);
  usePmProjectStore.setState({ projects: [project] } as never);
});

describe("GroupMembersPanel — project group prompt card retired (ADR-135)", () => {
  it("never shows the group chat prompt card", async () => {
    for (const who of [
      () => loginAs(ME),
      () => loginAs(OWNER),
      () => loginAs(ME, "admin"),
    ] as const) {
      who();
      await act(async () => {
        render(<GroupMembersPanel width={260} />);
      });
      expect(screen.queryByTestId("group-chat-prompt")).toBeNull();
    }
  });
});

describe("GroupMembersPanel — project group auto-route (ADR-137)", () => {
  const withAgent = {
    ...project,
    members: [
      { instance_id: ME, kind: "user", added_at: "2026-01-01T00:00:00Z" },
      { instance_id: "ag-1", kind: "agent", added_at: "2026-01-01T00:00:00Z" },
    ],
  } as unknown as PmProject;

  /** Route the route GET separately from the prompt GET. */
  function stubFetch(autoRoute: boolean, editable: boolean) {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => ({
        ok: true,
        status: 200,
        json: async () =>
          String(url).endsWith("/route")
            ? {
                auto_route: autoRoute,
                route_prompt: autoRoute ? "notes" : null,
                default_prompt: "Default.",
                editable,
              }
            : { content: "Prompt.", is_default: true, editable: true },
      })),
    );
  }

  it("shows the route card to a PLAIN member read-only (the read is open)", async () => {
    usePmProjectStore.setState({ projects: [withAgent] } as never);
    stubFetch(true, false);
    loginAs(ME);
    await act(async () => {
      render(<GroupMembersPanel width={260} />);
    });
    const toggle = (await screen.findByTestId("group-route-switch")) as HTMLInputElement;
    // Read-only for a non-governor: the panel mirrors the server's answer
    // instead of re-deriving the governance rule.
    await waitFor(() => expect(toggle.checked).toBe(true));
    expect(toggle.disabled).toBe(true);
    expect(screen.getByTestId("group-route").textContent).toContain("Auto-route");
  });

  it("renders the switch writable for the owner", async () => {
    usePmProjectStore.setState({ projects: [withAgent] } as never);
    stubFetch(false, true);
    loginAs(OWNER);
    await act(async () => {
      render(<GroupMembersPanel width={260} />);
    });
    const toggle = (await screen.findByTestId("group-route-switch")) as HTMLInputElement;
    await waitFor(() => expect(toggle.disabled).toBe(false));
    expect(toggle.checked).toBe(false);
  });
});
