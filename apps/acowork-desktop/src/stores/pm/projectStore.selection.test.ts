/**
 * Selection rules for Projects home: load must not auto-pick [0], and
 * deleting the focused project returns to null (home).
 */

import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  listProjects: vi.fn(),
  listProjectCounts: vi.fn(),
  deleteProject: vi.fn(),
}));

vi.mock("../../lib/pm-api", () => ({
  PmApiError: class PmApiError extends Error {
    status = 500;
  },
  listProjects: () => mocks.listProjects(),
  listProjectCounts: () => mocks.listProjectCounts(),
  deleteProject: (pid: string) => mocks.deleteProject(pid),
}));
vi.mock("../../lib/logger", () => ({
  log: { debug: () => {}, info: () => {}, warn: () => {}, error: () => {} },
}));

const { usePmProjectStore } = await import("./projectStore");

function project(id: string, title = id) {
  return {
    id,
    title,
    description: "",
    status: "active" as const,
    created_by: "u1",
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    metadata: {},
    members: [],
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  mocks.listProjectCounts.mockResolvedValue([]);
  mocks.deleteProject.mockResolvedValue(undefined);
  usePmProjectStore.setState({
    projects: [],
    selected: null,
    loading: false,
    error: null,
    errorStatus: null,
    updatedAt: null,
    counts: {},
  });
});

describe("projectStore selection for home", () => {
  it("load with null selection stays on home (does not pick first)", async () => {
    mocks.listProjects.mockResolvedValue([project("p-1"), project("p-2")]);
    await usePmProjectStore.getState().loadProjects();
    expect(usePmProjectStore.getState().projects).toHaveLength(2);
    expect(usePmProjectStore.getState().selected).toBeNull();
  });

  it("load keeps the prior selection when it still exists", async () => {
    usePmProjectStore.setState({ selected: project("p-2") });
    mocks.listProjects.mockResolvedValue([project("p-1"), project("p-2", "Two")]);
    await usePmProjectStore.getState().loadProjects();
    expect(usePmProjectStore.getState().selected?.id).toBe("p-2");
    expect(usePmProjectStore.getState().selected?.title).toBe("Two");
  });

  it("load clears selection when the prior id disappeared", async () => {
    usePmProjectStore.setState({ selected: project("gone") });
    mocks.listProjects.mockResolvedValue([project("p-1")]);
    await usePmProjectStore.getState().loadProjects();
    expect(usePmProjectStore.getState().selected).toBeNull();
  });

  it("delete selected returns to home (null), not the next first", async () => {
    usePmProjectStore.setState({
      projects: [project("p-1"), project("p-2")],
      selected: project("p-1"),
    });
    const ok = await usePmProjectStore.getState().deleteProject("p-1");
    expect(ok).toBe(true);
    expect(usePmProjectStore.getState().projects.map((p) => p.id)).toEqual(["p-2"]);
    expect(usePmProjectStore.getState().selected).toBeNull();
  });
});
