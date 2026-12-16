// @vitest-environment jsdom
/**
 * ExploreBlock — the folded "work detail" block of a chat transcript.
 *
 * Why this file exists — the failures the fold must not reintroduce:
 *   1. a transcript whose body is the agent's scratchpad. The explore block
 *      is a SUMMARY line; the reader opens it when they want the tool trace.
 *      A block that opens itself on every tool call turns the conversation
 *      into a wall of thinking (this is the 2026-11-11 default-folded rule,
 *      mirroring ADR-106's 2026-11-10 revision of the chat-side execution
 *      block);
 *   2. an authorization button behind a fold. A control the reader cannot
 *      see is a control they cannot answer (ADR-106 D8) — so a pending tool
 *      authorization opens the block on its own;
 *   3. a block that never closes again. The authorization was a question;
 *      once it is answered the block returns to its resting folded shape,
 *      otherwise the transcript keeps a permanently-open tool list;
 *   4. a fold that fights the reader. A block the reader opened BY HAND
 *      stays open — the authorization's answer must not close a panel the
 *      reader is still reading.
 *
 * The environment has no layout (jsdom), so the assertions are about the
 * rendered TREE (what is in the DOM), not about pixels.
 */
import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ExploreBlock } from "./ExploreBlock";
import type { ChatMessage, ToolApprovalNeededEvent } from "../../lib/types";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({
    t: (key: string, opts?: { count?: number }) =>
      opts && typeof opts.count === "number" ? `${key}:${opts.count}` : key,
  }),
}));

/** A tool_call row — the item an authorization is matched against. */
function toolCall(id: string, toolCallId = "call-1"): ChatMessage {
  return {
    id,
    type: "tool_call",
    content: JSON.stringify({ command: "ls -la" }),
    timestamp: 1000,
    toolName: "bash",
    toolCallId,
  };
}

/** A tool_result row closing a `bash` call — the same tool, already answered. */
function toolResult(id: string, toolCallId = "call-1"): ChatMessage {
  return {
    id,
    type: "tool_result",
    content: "total 0",
    timestamp: 2000,
    toolName: "bash",
    toolCallId,
    toolStatus: "success",
  };
}

/** A thought row — the "thinking" half of the explore block. */
function thought(id: string): ChatMessage {
  return {
    id,
    type: "thought",
    content: "let me look around",
    timestamp: 1000,
  };
}

/** An approval event bound to `call-1`. */
function approval(overrides: Partial<ToolApprovalNeededEvent> = {}): ToolApprovalNeededEvent {
  return {
    type: "tool_approval_needed",
    request_id: "req-1",
    tool_name: "bash",
    risk_level: "Medium",
    tool_call_id: "call-1",
    session_id: "sess-1",
    ...overrides,
  };
}

/** The block's header toggle. */
function header(container: HTMLElement): HTMLElement {
  return container.querySelector("button[aria-expanded]") as HTMLElement;
}

/** The Allow / Deny pair, or null when no authorization is on screen. */
function approvalButtons(container: HTMLElement): HTMLElement[] {
  return Array.from(container.querySelectorAll("button")).filter((b) =>
    b.textContent === "Allow" || b.textContent === "Deny",
  );
}

describe("ExploreBlock — folded by default", () => {
  it("rests folded, so the tool trace is not the transcript's body", () => {
    const { container } = render(
      <ExploreBlock items={[thought("t1"), toolCall("c1")]} isStreaming={false} />,
    );

    expect(header(container).getAttribute("aria-expanded")).toBe("false");
    // The tool row itself is NOT in the DOM while the block is folded.
    expect(container.textContent).not.toContain("bash");
  });

  it("does not open itself while the agent is exploring", () => {
    // A tool_call with no result yet = work in flight.  The old state
    // machine opened the block on exactly this signal; the folded default
    // must not.
    const { container } = render(
      <ExploreBlock items={[toolCall("c1")]} isStreaming={true} />,
    );

    expect(header(container).getAttribute("aria-expanded")).toBe("false");
  });

  it("opens on the reader's click and closes again on the next click", () => {
    const { container } = render(
      <ExploreBlock items={[thought("t1"), toolCall("c1")]} isStreaming={false} />,
    );

    fireEvent.click(header(container));
    expect(header(container).getAttribute("aria-expanded")).toBe("true");
    expect(container.textContent).toContain("bash");

    fireEvent.click(header(container));
    expect(header(container).getAttribute("aria-expanded")).toBe("false");
  });
});

describe("ExploreBlock — a nested scroller the reader can leave", () => {
  it("passes the wheel on to the transcript once the block is at its own end", () => {
    // The block is a scroll container INSIDE the transcript's. Containing the
    // wheel (`overscroll-contain`) or stopping it unconditionally traps the
    // cursor's whole gesture: the transcript stops scrolling until the pointer
    // leaves the block. jsdom has no layout, so the block always reports
    // "cannot scroll further" — exactly the reported state.
    const reachedTranscript = vi.fn();
    const { container } = render(
      <div onWheel={reachedTranscript}>
        <ExploreBlock items={[thought("t1"), toolCall("c1")]} isStreaming={false} />
      </div>,
    );
    fireEvent.click(header(container));

    const viewport = container.querySelector(".overlay-scrollbar-viewport") as HTMLElement;
    expect(viewport).not.toBeNull();
    expect(container.querySelector(".overscroll-contain")).toBeNull();

    fireEvent.wheel(viewport, { deltaY: -120 });
    expect(reachedTranscript).toHaveBeenCalled();
  });
});

describe("ExploreBlock — the authorization opens the block", () => {
  it("opens when a tool authorization is pending, so the button is answerable", () => {
    const { container } = render(
      <ExploreBlock
        items={[toolCall("c1")]}
        isStreaming={false}
        currentSessionId="sess-1"
        pendingApproval={{ "call-1": approval() }}
        onApprove={vi.fn()}
      />,
    );

    expect(header(container).getAttribute("aria-expanded")).toBe("true");
    expect(approvalButtons(container)).toHaveLength(2);
  });

  it("folds itself again once the decision lands", () => {
    const onApprove = vi.fn();
    const { container, rerender } = render(
      <ExploreBlock
        items={[toolCall("c1")]}
        isStreaming={false}
        currentSessionId="sess-1"
        pendingApproval={{ "call-1": approval() }}
        onApprove={onApprove}
      />,
    );
    expect(header(container).getAttribute("aria-expanded")).toBe("true");

    // The store clears `pendingApproval` once the decision is delivered.
    rerender(
      <ExploreBlock
        items={[toolCall("c1")]}
        isStreaming={false}
        currentSessionId="sess-1"
        pendingApproval={{}}
        onApprove={onApprove}
      />,
    );

    expect(header(container).getAttribute("aria-expanded")).toBe("false");
  });

  it("folds on the click itself, before the store round-trip answers", () => {
    const onApprove = vi.fn();
    const { container } = render(
      <ExploreBlock
        items={[toolCall("c1")]}
        isStreaming={false}
        currentSessionId="sess-1"
        pendingApproval={{ "call-1": approval() }}
        onApprove={onApprove}
      />,
    );

    const allow = approvalButtons(container).find((b) => b.textContent === "Allow")!;
    fireEvent.click(allow);

    expect(onApprove).toHaveBeenCalledWith("allow", expect.objectContaining({ request_id: "req-1" }));
    expect(header(container).getAttribute("aria-expanded")).toBe("false");
  });

  it("leaves a block the reader opened by hand open when the decision lands", () => {
    const onApprove = vi.fn();
    const { container } = render(
      <ExploreBlock
        items={[toolCall("c1")]}
        isStreaming={false}
        currentSessionId="sess-1"
        pendingApproval={{ "call-1": approval() }}
        onApprove={onApprove}
      />,
    );

    // The reader closes it by hand: the pending decision must not re-open
    // the block behind their back.
    fireEvent.click(header(container));
    expect(header(container).getAttribute("aria-expanded")).toBe("false");

    // The reader opens it by hand, then the decision lands.
    fireEvent.click(header(container));
    expect(header(container).getAttribute("aria-expanded")).toBe("true");
  });

  it("stays open while another authorization is still pending", () => {
    const onApprove = vi.fn();
    const { container } = render(
      <ExploreBlock
        items={[toolCall("c1"), toolCall("c2", "call-2")]}
        isStreaming={false}
        currentSessionId="sess-1"
        pendingApproval={{
          "call-1": approval(),
          "call-2": approval({ request_id: "req-2", tool_call_id: "call-2" }),
        }}
        onApprove={onApprove}
      />,
    );
    expect(header(container).getAttribute("aria-expanded")).toBe("true");

    // Answering the FIRST of the two must not hide the second one's button.
    const allow = approvalButtons(container).find((b) => b.textContent === "Allow")!;
    fireEvent.click(allow);

    expect(onApprove).toHaveBeenCalledTimes(1);
    expect(header(container).getAttribute("aria-expanded")).toBe("true");
  });
});

describe("ExploreBlock — the pending set, not a boolean", () => {
  it("opens once for the second authorization that arrives later", () => {
    const onApprove = vi.fn();
    const { container, rerender } = render(
      <ExploreBlock
        items={[toolCall("c1"), toolCall("c2", "call-2")]}
        isStreaming={false}
        currentSessionId="sess-1"
        pendingApproval={{ "call-1": approval() }}
        onApprove={onApprove}
      />,
    );
    expect(header(container).getAttribute("aria-expanded")).toBe("true");

    // A second authorization arrives: the block is already open, and it
    // must STAY open for the second one.
    rerender(
      <ExploreBlock
        items={[toolCall("c1"), toolCall("c2", "call-2")]}
        isStreaming={false}
        currentSessionId="sess-1"
        pendingApproval={{
          "call-1": approval(),
          "call-2": approval({ request_id: "req-2", tool_call_id: "call-2" }),
        }}
        onApprove={onApprove}
      />,
    );
    expect(header(container).getAttribute("aria-expanded")).toBe("true");
    expect(approvalButtons(container)).toHaveLength(4);
  });

  it("keeps the block open when the first of two decisions lands", () => {
    const onApprove = vi.fn();
    const { container, rerender } = render(
      <ExploreBlock
        items={[toolCall("c1"), toolCall("c2", "call-2")]}
        isStreaming={false}
        currentSessionId="sess-1"
        pendingApproval={{
          "call-1": approval(),
          "call-2": approval({ request_id: "req-2", tool_call_id: "call-2" }),
        }}
        onApprove={onApprove}
      />,
    );

    // The first decision lands; the second one is still waiting.
    rerender(
      <ExploreBlock
        items={[toolCall("c1"), toolCall("c2", "call-2")]}
        isStreaming={false}
        currentSessionId="sess-1"
        pendingApproval={{
          "call-2": approval({ request_id: "req-2", tool_call_id: "call-2" }),
        }}
        onApprove={onApprove}
      />,
    );

    expect(header(container).getAttribute("aria-expanded")).toBe("true");
    expect(approvalButtons(container)).toHaveLength(2);
  });
});

describe("ExploreBlock — the authorization opens the block, whatever the block already did", () => {
  it("opens when the same tool has already run once in this block", () => {
    // The shape an execution session actually has: the agent ran `bash`
    // earlier in the same block (call-1, answered), and its NEXT `bash`
    // call is parked on an authorization (call-2). Matching the pending
    // authorization against the block by TOOL NAME — as an earlier
    // revision did — finds call-1's result and concludes the question is
    // already settled, so the block stays folded and the button the human
    // owes the agent is behind it.
    const { container } = render(
      <ExploreBlock
        items={[toolCall("c1", "call-1"), toolResult("r1", "call-1"), toolCall("c2", "call-2")]}
        isStreaming={false}
        currentSessionId="sess-1"
        pendingApproval={{ "call-2": approval({ request_id: "req-2", tool_call_id: "call-2" }) }}
        onApprove={vi.fn()}
      />,
    );

    expect(header(container).getAttribute("aria-expanded")).toBe("true");
    expect(approvalButtons(container)).toHaveLength(2);
  });

  it("opens once the tool_call row lands, when the authorization arrived first", () => {
    // The approval event and the `tool_call` record are separate messages
    // on separate channels; the event may well be seen before the row it
    // belongs to is in `items[]`. The block must still open when the row
    // arrives — the pending SET is what the fold reacts to, not the moment
    // the event landed.
    const { container, rerender } = render(
      <ExploreBlock
        items={[thought("t1")]}
        isStreaming={false}
        currentSessionId="sess-1"
        pendingApproval={{ "call-1": approval() }}
        onApprove={vi.fn()}
      />,
    );
    expect(header(container).getAttribute("aria-expanded")).toBe("false");

    rerender(
      <ExploreBlock
        items={[thought("t1"), toolCall("c1")]}
        isStreaming={false}
        currentSessionId="sess-1"
        pendingApproval={{ "call-1": approval() }}
        onApprove={vi.fn()}
      />,
    );
    expect(header(container).getAttribute("aria-expanded")).toBe("true");
  });

  it("stays folded for an authorization whose tool call is already answered", () => {
    // A stale entry in `pendingApproval` (the decision landed, the row was
    // cleared) is not a question: opening the block for it would fold the
    // transcript back out for a control that no longer exists.
    const { container } = render(
      <ExploreBlock
        items={[toolCall("c1"), toolResult("r1")]}
        isStreaming={false}
        currentSessionId="sess-1"
        pendingApproval={{ "call-1": approval() }}
        onApprove={vi.fn()}
      />,
    );

    expect(header(container).getAttribute("aria-expanded")).toBe("false");
  });

  it("stays folded for an authorization belonging to another session", () => {
    const { container } = render(
      <ExploreBlock
        items={[toolCall("c1")]}
        isStreaming={false}
        currentSessionId="sess-1"
        pendingApproval={{ "call-1": approval({ session_id: "sess-2" }) }}
        onApprove={vi.fn()}
      />,
    );

    expect(header(container).getAttribute("aria-expanded")).toBe("false");
  });
});

/**
 * The row's text is the row's TEXT, not its layout. `summarizeToolCall` used
 * to cut the summary at 60 characters before it reached the DOM, so a row in a
 * wide window still showed `sed -n 140,240p apps/acowork-desktop/src/…` while
 * half its width was empty: the clip that decides where a one-line row ends is
 * the CSS `truncate` on the row's span, which measures the width that is
 * actually left after the icon, the label and the status column.
 *
 * jsdom performs no layout, so this guards the two things the fix is made of:
 * the whole summary reaches the DOM (no early `…`), and the element that clips
 * it is the one that can (the `truncate` span, carrying the full text as its
 * `title` so the part CSS hid stays reachable).
 */
describe("ExploreBlock — the tool row uses the width it has", () => {
  /** A `bash` row whose command is longer than the 60 chars the row used to cut at. */
  function longCommandCall(command: string): ChatMessage {
    return {
      id: "c-long",
      type: "tool_call",
      content: JSON.stringify({ command }),
      timestamp: 1000,
      toolName: "bash",
      toolCallId: "call-long",
    };
  }

  /** Render the block and open it, so the row is in the DOM. */
  function openRow(command: string): HTMLElement {
    const { container } = render(
      <ExploreBlock items={[longCommandCall(command)]} isStreaming={false} />,
    );
    fireEvent.click(header(container));
    return container;
  }

  /** The row's clipping span — the element that owns the truncation. */
  function summarySpan(container: HTMLElement): HTMLElement {
    const span = container.querySelector("span.truncate") as HTMLElement | null;
    expect(span).toBeTruthy();
    return span!;
  }

  it("hands the whole command to the DOM instead of cutting it at 60 characters", () => {
    const command = "sed -n 140,240p apps/acowork-desktop/src/components/layout/RightPanel.tsx | grep -n button";
    expect(command.length).toBeGreaterThan(60);

    const span = summarySpan(openRow(command));

    // The text is verbatim: no early `…` standing in for room the row had.
    expect(span.textContent).toBe(command);
    expect(span.textContent).not.toContain("…");
  });

  it("leaves the clipping to CSS, and keeps the hidden tail reachable", () => {
    const span = summarySpan(openRow("grep -rn explore apps/acowork-desktop/src/components/chat | head -40"));

    // `truncate` + `min-w-0` + `flex-1` is what turns the row's leftover width
    // into the clip point; without them the row would grow past its column.
    expect(span.className).toContain("min-w-0");
    expect(span.className).toContain("flex-1");
    // Whatever CSS clips is still readable on hover.
    expect(span.getAttribute("title")).toBe(span.textContent);
  });

  it("folds a multi-line command onto the row's one line", () => {
    const span = summarySpan(openRow("for f in *.tsx; do\n  grep -q $f src\n"));

    expect(span.textContent).toBe("for f in *.tsx; do grep -q $f src");
  });

  it("still bounds the row's text, so a pathological argument cannot bloat every row", () => {
    const span = summarySpan(openRow(`cat <<'EOF'\n${"x".repeat(5000)}\nEOF`));

    expect(span.textContent!.length).toBeLessThan(1000);
  });
});

describe("ExploreBlock — visual canvas card", () => {
  it("shows a canvas card for a figcraft save without expanding the fold", () => {
    const call: ChatMessage = {
      id: "c-fig",
      type: "tool_call",
      content: JSON.stringify({ path: "designs/home.figcraft" }),
      timestamp: 1000,
      toolName: "mcp_figcraft__save_file",
      toolCallId: "call-fig",
    };
    const result: ChatMessage = {
      id: "r-fig",
      type: "tool_result",
      content: "{}",
      timestamp: 1001,
      toolName: "mcp_figcraft__save_file",
      toolCallId: "call-fig",
      toolStatus: "success",
    };
    const { container } = render(
      <ExploreBlock items={[call, result]} isStreaming={false} currentSessionId="sess-1" />,
    );
    expect(header(container).getAttribute("aria-expanded")).toBe("false");
    expect(screen.getByTestId("visual-canvas-card")).toBeTruthy();
    expect(screen.getByText("home.figcraft")).toBeTruthy();
  });

  it("does not show a canvas card for ordinary tools", () => {
    const { container } = render(
      <ExploreBlock items={[toolCall("c1")]} isStreaming={false} />,
    );
    expect(container.querySelector("[data-testid=visual-canvas-card]")).toBeNull();
  });
});
