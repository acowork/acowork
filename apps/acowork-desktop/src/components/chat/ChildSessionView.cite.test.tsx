/**
 * ADR-135 §9.10 R2 #7 (citation is the entry point): the read-only child
 * transcript lands on the row a group answer cited.
 *
 * The citation's `chat_seq` is a *session* coordinate (0-based index over the
 * whole transcript), while the view fetches a window from the tail — so the
 * two have to be reconciled through `total` before anything can be highlighted.
 * Off by a window, the wrong row lights up or none does; this pins it.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { render } from "@testing-library/react";
import { ChildSessionView } from "./ChildSessionView";

const entry = (id: string, role: string, content: string) => ({
  id,
  ts: "2026-01-01T12:00:00.000Z",
  role,
  content,
});

function stubTranscript(messages: unknown[], total: number) {
  vi.stubGlobal(
    "fetch",
    vi.fn(async () =>
      new Response(JSON.stringify({ messages, total }), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    ),
  );
}

describe("ChildSessionView citation landing", () => {
  beforeEach(() => {
    // jsdom has no scrollIntoView; the landing calls it.
    Element.prototype.scrollIntoView = vi.fn();
  });
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("highlights the cited row, not its neighbour", async () => {
    stubTranscript(
      [entry("m0", "user", "在吗"), entry("m1", "assistant", "马上看")],
      2,
    );
    const { findByTestId } = render(
      <ChildSessionView
        agentId="agent-1"
        target={{ name: "chat", sessionId: "chat-1" }}
        citeSeq={1}
      />,
    );
    const cited = await findByTestId("subagent-cited-row");
    expect(cited.textContent).toContain("马上看");
  });

  it("reconciles a citation with a tail window that starts past row 0", async () => {
    // total 4, window of 2 → the two messages are session rows 2 and 3.
    stubTranscript(
      [entry("m2", "user", "第三个"), entry("m3", "assistant", "第四个")],
      4,
    );
    const { findByTestId } = render(
      <ChildSessionView
        agentId="agent-1"
        target={{ name: "chat", sessionId: "chat-1" }}
        citeSeq={3}
      />,
    );
    const cited = await findByTestId("subagent-cited-row");
    expect(cited.textContent).toContain("第四个");
  });

  // ADR-135 D12 U3 / §7 #8: the child view is read-only — no composer.
  it("does not render a composer or send control", async () => {
    stubTranscript([entry("m0", "user", "hi"), entry("m1", "assistant", "yo")], 2);
    const { container, findByText } = render(
      <ChildSessionView
        agentId="agent-1"
        target={{ name: "researcher", sessionId: "child-1" }}
      />,
    );
    await findByText("yo");
    expect(container.querySelector("textarea")).toBeNull();
    expect(container.querySelector("form")).toBeNull();
    expect(
      container.querySelector("[data-testid='composer'], [data-testid='chat-composer']"),
    ).toBeNull();
  });
});
