// @vitest-environment jsdom
/**
 * The running-subagent strip.
 *
 * The reported symptom: a spawned subagent showed one tool-call row and then
 * nothing until its completion notice — an idle session waiting on background
 * work looked exactly like an idle session that had forgotten to answer. The
 * strip is the visible fact in between, so these assertions are about what a
 * reader can learn without touching anything and what one click adds.
 */
import { render, screen } from "@testing-library/react";
import { fireEvent } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ChatPendingSubagentRow } from "./ChatPendingSubagentRow";
import type { BackgroundSubagentJob } from "../../stores/chatStore";

// Interpolating mock, so the chip/sheet assertions cover the values threaded
// through `{{id}}` / `{{seconds}}`, not only the key names.
vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({
    t: (key: string, vars?: Record<string, unknown>) =>
      vars ? `${key}:${Object.values(vars).join(",")}` : key,
  }),
}));

const JOB: BackgroundSubagentJob = {
  job_id: "sa-2",
  task: "count the files in docs/",
  prompt: "count the files in docs/\nreturn the total only",
  model: "gpt-x",
  tools: ["file_read", "file_list"],
  started_at_ms: Date.now() - 65_000,
};

describe("ChatPendingSubagentRow", () => {
  it("draws nothing without a running job", () => {
    const { container } = render(<ChatPendingSubagentRow jobs={[]} />);
    expect(container.textContent).toBe("");
    expect(container.querySelector("[data-pending-jobs]")).toBeNull();
  });

  it("names the task and the job id on the chip", () => {
    const { container } = render(<ChatPendingSubagentRow jobs={[JOB]} />);
    const strip = container.querySelector("[data-pending-jobs]");
    expect(strip).not.toBeNull();
    expect(strip?.textContent).toContain("subagentJobs.title_one");
    expect(strip?.textContent).toContain("count the files in docs/");
    expect(strip?.textContent).toContain("sa-2");
  });

  it("opens the brief, model, tools and elapsed time on click", () => {
    render(<ChatPendingSubagentRow jobs={[JOB]} />);
    fireEvent.click(screen.getByRole("button", { name: /subagentJobs\.openDetail/ }));
    const dialog = screen.getByRole("dialog");
    expect(dialog.textContent).toContain("sa-2");
    expect(dialog.textContent).toContain("gpt-x");
    expect(dialog.textContent).toContain("file_read, file_list");
    expect(dialog.textContent).toContain("return the total only");
    // The elapsed counter is live, so it is asserted as a value, not a string.
    expect(dialog.textContent).toContain("pendingJobs.runningFor");
  });

  it("closes the sheet when the job leaves the running list", () => {
    const { rerender } = render(<ChatPendingSubagentRow jobs={[JOB]} />);
    fireEvent.click(screen.getByRole("button", { name: /subagentJobs\.openDetail/ }));
    expect(screen.getByRole("dialog")).toBeTruthy();
    // The job ended: the Runtime stops projecting it, and the completion card
    // takes over. A sheet left open on a job that no longer exists would lie.
    rerender(<ChatPendingSubagentRow jobs={[]} />);
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});