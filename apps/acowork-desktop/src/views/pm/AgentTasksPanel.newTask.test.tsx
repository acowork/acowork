/**
 * 新建任务 from the bot's Tasks panel: the panel is `assignee`-scoped (tasks
 * from every project), so the button asks WHICH project first — through the
 * command palette's project-picker step, not a private dropdown — and the task
 * dialog is then opened in create mode for that project.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { AgentTasksPanel } from "./AgentTasksPanel";
import { useLayoutStore } from "../../stores/layoutStore";

vi.mock("./TasksColumnFlow", () => ({
  TasksColumnFlow: ({ onNewTask }: { onNewTask?: () => void }) => (
    <button data-testid="tasks-new" onClick={onNewTask} />
  ),
}));

const AGENT = "agent-1";

afterEach(() => {
  cleanup();
  useLayoutStore.setState({ treePalette: { open: false, mode: "search" } });
});

describe("AgentTasksPanel new task", () => {
  it("raises the project picker of the command palette", () => {
    render(<AgentTasksPanel agentId={AGENT} />);

    // Nothing open until the button is pressed.
    expect(useLayoutStore.getState().treePalette.open).toBe(false);

    fireEvent.click(screen.getByTestId("tasks-new"));

    expect(useLayoutStore.getState().treePalette).toEqual({
      open: true,
      mode: "create",
      pickProject: true,
    });
  });
});
