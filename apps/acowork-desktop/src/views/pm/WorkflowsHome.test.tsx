import { beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("../../components/common/ProjectAvatar", () => ({
  ProjectAvatar: () => <span data-testid="avatar" />,
  DefaultIcon: () => <span data-testid="default-icon" />,
}));

import { WorkflowsHome } from "./WorkflowsHome";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";

beforeEach(() => {
  cleanup();
  usePmWorkflowStore.setState({
    workflows: [],
    selected: null,
    counts: {},
    creating: false,
  });
});

describe("WorkflowsHome", () => {
  it("shows empty CTA and opens create", () => {
    render(<WorkflowsHome />);
    expect(screen.getByTestId("workflows-home")).toBeTruthy();
    expect(screen.getByText("pm.workflowsEmptyTitle")).toBeTruthy();
    fireEvent.click(screen.getAllByText("pm.newWorkflow")[0]!);
    expect(usePmWorkflowStore.getState().creating).toBe(true);
  });

  it("lists cards and selects on click", () => {
    usePmWorkflowStore.setState({
      workflows: [
        {
          id: "w-1",
          title: "Flow",
          description: "",
          status: "active",
          created_by: "u1",
          created_at: "",
          updated_at: "",
          metadata: {},
          members: [],
          definition: { nodes: [], edges: [] },
        },
      ],
    });
    render(<WorkflowsHome />);
    expect(screen.getByText("Flow")).toBeTruthy();
    fireEvent.click(screen.getByTestId("workflows-home-card-w-1"));
    expect(usePmWorkflowStore.getState().selected?.id).toBe("w-1");
  });
});