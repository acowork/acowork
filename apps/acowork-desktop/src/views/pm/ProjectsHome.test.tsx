import { beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("../../components/common/ProjectAvatar", () => ({
  ProjectAvatar: () => <span data-testid="avatar" />,
  DefaultIcon: () => <span data-testid="default-icon" />,
}));

import { ProjectsHome } from "./ProjectsHome";
import { usePmProjectStore } from "../../stores/pm/projectStore";

beforeEach(() => {
  cleanup();
  usePmProjectStore.setState({
    projects: [],
    selected: null,
    counts: {},
    creating: false,
  });
});

describe("ProjectsHome", () => {
  it("shows empty CTA and opens create", () => {
    render(<ProjectsHome />);
    expect(screen.getByTestId("projects-home")).toBeTruthy();
    expect(screen.getByText("pm.emptyTitle")).toBeTruthy();
    fireEvent.click(screen.getAllByText("pm.newProject")[0]!);
    expect(usePmProjectStore.getState().creating).toBe(true);
  });

  it("lists cards and selects on click", () => {
    usePmProjectStore.setState({
      projects: [
        {
          id: "p-1",
          title: "Alpha",
          description: "desc",
          status: "active",
          created_by: "u1",
          created_at: "",
          updated_at: "",
          metadata: {},
          members: [],
        },
      ],
      counts: { "p-1": { total: 3, submitted: 1 } },
    });
    render(<ProjectsHome />);
    expect(screen.getByText("Alpha")).toBeTruthy();
    fireEvent.click(screen.getByTestId("projects-home-card-p-1"));
    expect(usePmProjectStore.getState().selected?.id).toBe("p-1");
  });
});
