import { afterEach, describe, expect, it } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { ExecSessionCapsuleBar } from "./ExecSessionCapsuleBar";
import { useSubagentCapsuleStore } from "../../stores/subagentCapsuleStore";

describe("ExecSessionCapsuleBar", () => {
  afterEach(() => {
    useSubagentCapsuleStore.setState({ agents: {} });
  });

  it("renders nothing until an execute session is opened", () => {
    const { container } = render(<ExecSessionCapsuleBar agentId="a1" />);
    expect(container.querySelector("[data-testid='exec-session-capsule-bar']")).toBeNull();
  });

  it("titles the capsule from the final answer prefix", () => {
    useSubagentCapsuleStore.getState().openAgentSession("a1", "exec-1", {
      label: "提交已完成，工作区没有未提交的改动",
    });
    render(<ExecSessionCapsuleBar agentId="a1" />);
    expect(screen.getByTestId("exec-session-capsule").textContent).toMatch(
      /提交已完成/,
    );
  });

  it("highlights the active capsule; clicking it again returns to chat", () => {
    const store = useSubagentCapsuleStore.getState();
    store.openAgentSession("a1", "exec-1", { label: "done work" });
    store.openAgentSession("a1", "exec-2", { label: "other" });

    render(<ExecSessionCapsuleBar agentId="a1" />);
    const capsules = screen.getAllByTestId("exec-session-capsule");
    expect(capsules).toHaveLength(2);
    expect(capsules[1]!.getAttribute("data-active")).toBe("true");
    // Solid accent fill + white ink — not the outlined ghost wash.
    expect(capsules[1]!.className).toMatch(/bg-accent-strong/);
    expect(capsules[1]!.className).toMatch(/text-white/);
    expect(capsules[1]!.className).not.toMatch(/text-accent\b/);

    fireEvent.click(capsules[1]!);
    expect(useSubagentCapsuleStore.getState().agents.a1?.activeAgentSessionId).toBeNull();

    fireEvent.click(screen.getAllByTestId("exec-session-capsule")[0]!);
    expect(useSubagentCapsuleStore.getState().agents.a1?.activeAgentSessionId).toBe(
      "exec-1",
    );
  });

  it("back button returns to the chat list without dropping capsules", () => {
    useSubagentCapsuleStore.getState().openAgentSession("a1", "exec-1", {
      label: "done work",
    });
    render(<ExecSessionCapsuleBar agentId="a1" />);
    fireEvent.click(screen.getByTestId("exec-session-back"));
    const agent = useSubagentCapsuleStore.getState().agents.a1!;
    expect(agent.activeAgentSessionId).toBeNull();
    expect(agent.agentSessions).toHaveLength(1);
  });

  it("hides the native horizontal scrollbar (ScrollableTabBar contract)", () => {
    useSubagentCapsuleStore.getState().openAgentSession("a1", "exec-1", {
      label: "one",
    });
    const { container } = render(<ExecSessionCapsuleBar agentId="a1" />);
    const scroller = container.querySelector(".overflow-x-auto");
    expect(scroller).toBeTruthy();
    expect(scroller!.className).toMatch(/\[&::-webkit-scrollbar\]:hidden/);
  });

  it("folds a group chat's members into one row with one foreground", () => {
    const store = useSubagentCapsuleStore.getState();
    store.openAgentSession("a1", "exec-1", { label: "member one" });
    store.openAgentSession("a2", "exec-2", { label: "member two" });

    render(<ExecSessionCapsuleBar agentId={["a1", "a2"]} />);
    const capsules = screen.getAllByTestId("exec-session-capsule");
    expect(capsules).toHaveLength(2);
    // The second open stepped the first member's foreground back.
    expect(useSubagentCapsuleStore.getState().agents.a1?.activeAgentSessionId).toBeNull();
    expect(capsules[1]!.getAttribute("data-active")).toBe("true");

    fireEvent.click(capsules[0]!);
    const agents = useSubagentCapsuleStore.getState().agents;
    expect(agents.a1?.activeAgentSessionId).toBe("exec-1");
    expect(agents.a2?.activeAgentSessionId).toBeNull();

    // X drops the capsule from its own member's bucket only.
    fireEvent.click(screen.getByLabelText(/member two/i));
    expect(useSubagentCapsuleStore.getState().agents.a2?.agentSessions).toEqual([]);
    expect(useSubagentCapsuleStore.getState().agents.a1?.agentSessions).toHaveLength(1);
  });

  it("X removes the capsule from the row", () => {
    useSubagentCapsuleStore.getState().openAgentSession("a1", "exec-1", {
      label: "done work",
    });
    render(<ExecSessionCapsuleBar agentId="a1" />);
    fireEvent.click(screen.getByLabelText(/done work/i));
    expect(useSubagentCapsuleStore.getState().agents.a1?.agentSessions).toEqual([]);
  });
});
