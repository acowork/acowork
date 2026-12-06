/**
 * workingClockStore —— 「bot 现在干了多久」的记账口。
 *
 * 钉住三件事：
 *  1. 只在 idle → working 的**转换**上记起点（不是每次状态推送都记，否则
 *     每来一个 token 就把起点往后推，时长永远停在 0 分钟）；
 *  2. working → idle 就清掉（第二次干活要重新计时）；
 *  3. 一只 bot 的多个 session 里只要有一个在 processing 就算在干活。
 */
import { beforeEach, describe, expect, it } from "vitest";
import { resetWorkingClock, useWorkingClockStore } from "./workingClockStore";
import { useChatStore } from "./chatStore";

type Status = { status: string };

function setSessions(sessions: Record<string, Record<string, { sessionStatus?: Status }>>) {
  const agentStates = Object.fromEntries(
    Object.entries(sessions).map(([agentId, byId]) => [agentId, { sessionStates: byId }]),
  );
  useChatStore.setState({ agentStates } as never);
}

beforeEach(() => {
  resetWorkingClock();
  useChatStore.setState({ agentStates: {} } as never);
});

describe("workingClockStore", () => {
  it("records the start on the idle → working edge, not on every later tick", async () => {
    setSessions({ "inst-a": { s1: { sessionStatus: { status: "idle" } } } });
    expect(useWorkingClockStore.getState().workingSince).toEqual({});

    setSessions({ "inst-a": { s1: { sessionStatus: { status: "thinking" } } } });
    const started = useWorkingClockStore.getState().workingSince["inst-a"];
    expect(typeof started).toBe("number");

    setSessions({ "inst-a": { s1: { sessionStatus: { status: "llm_streaming" } } } });
    expect(useWorkingClockStore.getState().workingSince["inst-a"]).toBe(started);
  });

  it("forgets the start once the bot goes idle again", () => {
    setSessions({ "inst-a": { s1: { sessionStatus: { status: "thinking" } } } });
    expect(useWorkingClockStore.getState().workingSince["inst-a"]).toBeDefined();

    setSessions({ "inst-a": { s1: { sessionStatus: { status: "idle" } } } });
    expect(useWorkingClockStore.getState().workingSince).toEqual({});
  });

  it("counts a bot as working while any of its sessions is processing", () => {
    setSessions({
      "inst-a": {
        s1: { sessionStatus: { status: "idle" } },
        s2: { sessionStatus: { status: "tool_executing" } },
      },
    });
    expect(useWorkingClockStore.getState().workingSince["inst-a"]).toBeDefined();

    // 那个 session 收工，但另一个还在干 —— 这只 bot 仍在干活。
    setSessions({
      "inst-a": {
        s1: { sessionStatus: { status: "idle" } },
        s2: { sessionStatus: { status: "idle" } },
      },
    });
    expect(useWorkingClockStore.getState().workingSince).toEqual({});
  });

  it("keeps bots independent", () => {
    setSessions({
      "inst-a": { s1: { sessionStatus: { status: "thinking" } } },
      "inst-b": { s1: { sessionStatus: { status: "idle" } } },
    });
    const since = useWorkingClockStore.getState().workingSince;
    expect(Object.keys(since)).toEqual(["inst-a"]);
  });

  it("clears everything on an explicit reset (logout / reconnect)", () => {
    setSessions({ "inst-a": { s1: { sessionStatus: { status: "thinking" } } } });
    resetWorkingClock();
    expect(useWorkingClockStore.getState().workingSince).toEqual({});
  });
});