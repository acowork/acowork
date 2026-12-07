// @vitest-environment jsdom
/**
 * Subagent completion card — the surface the giant bubble was replaced with.
 *
 * The reported symptom: a finished subagent painted its whole result (up to
 * 32 KB) as one centered system bubble in the middle of the transcript. Two
 * properties keep that from coming back:
 *   - folded by default, with the result body NOT in the DOM at all;
 *   - an outcome label, so a job that stopped at its guard cannot read as a
 *     finished answer.
 */
import { render, screen } from "@testing-library/react";
import { fireEvent } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { SubagentCompletedCard, subagentCompletedCardProps } from "./SubagentCompletedCard";

// Interpolating mock: the folded line must be checked for the job id it
// actually carries, and a `t` that drops `{{id}}` would hide a real bug.
vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({
    t: (key: string, vars?: Record<string, unknown>) =>
      vars ? `${key}:${Object.values(vars).join(",")}` : key,
  }),
}));
vi.mock("../editor/markdownLinkResolver", () => ({
  handleChatMarkdownLinkClick: vi.fn(),
  markdownUrlTransform: (url: string) => url,
}));
vi.mock("./CodeBlock", () => ({
  CodeBlock: ({ code }: { language: string; code: string }) => <code>{code}</code>,
}));

const RESULT = "There are 42 files under docs/.";

function completedMeta() {
  return {
    type: "subagent_completed",
    job_id: "sa-3",
    state: "completed",
    turns: 4,
    spent_tokens: 5120,
    model: "gpt-x",
    task: "count the files in docs/",
  };
}

const NOTICE = [
  "[subagent finished] job_id=sa-3 state=completed turns=4 tokens=5120",
  "task: count the files in docs/",
  "model: gpt-x",
  "--- result ---",
  RESULT,
].join("\n");

describe("SubagentCompletedCard", () => {
  it("folds by default: the result body is not in the DOM", () => {
    const { container } = render(
      <SubagentCompletedCard {...subagentCompletedCardProps(completedMeta(), NOTICE)} />,
    );
    expect(container.querySelector("[data-subagent-completed]")).not.toBeNull();
    expect(container.textContent).not.toContain(RESULT);
    expect(screen.getByRole("button").getAttribute("aria-expanded")).toBe("false");
    // The folded line still names the job and how it ended.
    expect(container.textContent).toContain("sa-3");
    expect(container.textContent).toContain("subagentJobs.state.completed");
  });

  it("shows the result, task and model once expanded", () => {
    const { container } = render(
      <SubagentCompletedCard {...subagentCompletedCardProps(completedMeta(), NOTICE)} />,
    );
    fireEvent.click(screen.getByRole("button"));
    expect(container.querySelector("[data-subagent-result]")?.textContent).toContain(
      RESULT,
    );
    expect(container.textContent).toContain("count the files in docs/");
    expect(container.textContent).toContain("gpt-x");
    expect(container.textContent).toContain("5120");
  });

  it("labels a job that stopped at its guard instead of reading as an answer", () => {
    const { container } = render(
      <SubagentCompletedCard
        {...subagentCompletedCardProps(
          { job_id: "sa-9", state: "hard_killed", turns: 500 },
          "[subagent stopped early] job_id=sa-9 state=hard_killed turns=500 tokens=9\n--- result ---\n[incomplete] max_turns=500 exhausted",
        )}
      />,
    );
    expect(container.textContent).toContain("subagentJobs.state.hardKilled");
    expect(container.textContent).not.toContain("subagentJobs.state.completed");
  });

  it("survives a notice with no metadata at all", () => {
    const { container } = render(
      <SubagentCompletedCard {...subagentCompletedCardProps(undefined, NOTICE)} />,
    );
    expect(container.textContent).toContain("sa-3");
  });
});