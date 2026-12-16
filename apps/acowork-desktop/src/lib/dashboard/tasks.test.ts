import { describe, expect, it } from "vitest";
import {
  buildContainerHistory,
  buildBotRows,
  groupInProgress,
  isOpenTask,
  pickOpenTasks,
  sumTokens,
  sumWorked,
  taskRowFrom,
} from "./tasks";
import { failedSource, loadingSource, okSource } from "./types";

const names = {
  projects: [{ id: "p-1", title: "Alpha" }],
  workflows: [{ id: "w-1", title: "Beta" }],
};

function row(overrides: Record<string, unknown> = {}) {
  return {
    id: "t-1",
    title: "Task",
    status: "pending",
    project_id: "p-1",
    workflow_id: null,
    updated_at: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

describe("isOpenTask", () => {
  it("treats done and cancelled as finished, everything else as open", () => {
    expect(isOpenTask("done")).toBe(false);
    expect(isOpenTask("cancelled")).toBe(false);
    for (const status of ["pending", "in_progress", "submitted", "rejected"]) {
      expect(isOpenTask(status)).toBe(true);
    }
  });
});

describe("taskRowFrom", () => {
  it("resolves the container name, and leaves it null instead of printing an id", () => {
    expect(taskRowFrom(row(), names).container).toBe("Alpha");
    expect(taskRowFrom(row({ project_id: "p-unknown" }), names)).toEqual({
      ...taskRowFrom(row({ project_id: "p-unknown" }), names),
      container: null,
      containerKind: null,
    });
  });

  it("reads a workflow task's container off workflow_id", () => {
    const out = taskRowFrom(row({ project_id: null, workflow_id: "w-1" }), names);
    expect(out.container).toBe("Beta");
    expect(out.containerKind).toBe("workflow");
  });
});

describe("pickOpenTasks", () => {
  it("drops finished tasks and keeps the total before truncation", () => {
    const tasks = [
      row({ id: "a", status: "pending" }),
      row({ id: "b", status: "done" }),
      row({ id: "c", status: "cancelled" }),
      row({ id: "d", status: "in_progress" }),
    ];
    const out = pickOpenTasks(tasks, names, 1);
    expect(out.total).toBe(2);
    expect(out.rows.map((r) => r.id)).toEqual(["d"]);
  });

  it("orders by what I should touch first, then by recency", () => {
    const tasks = [
      row({ id: "submitted", status: "submitted", updated_at: "2026-03-04T00:00:00Z" }),
      row({ id: "rejected", status: "rejected", updated_at: "2026-03-03T00:00:00Z" }),
      row({ id: "pending", status: "pending", updated_at: "2026-03-02T00:00:00Z" }),
      row({ id: "running-old", status: "in_progress", updated_at: "2026-03-01T00:00:00Z" }),
      row({ id: "running-new", status: "in_progress", updated_at: "2026-03-05T00:00:00Z" }),
    ];
    expect(pickOpenTasks(tasks, names, 10).rows.map((r) => r.id)).toEqual([
      "running-new",
      "running-old",
      "pending",
      "rejected",
      "submitted",
    ]);
  });
});

describe("groupInProgress", () => {
  it("only counts tasks that are running, split by container kind", () => {
    const out = groupInProgress(
      [
        row({ id: "a", status: "in_progress", project_id: "p-1" }),
        row({ id: "b", status: "in_progress", project_id: "p-1" }),
        row({ id: "c", status: "in_progress", project_id: null, workflow_id: "w-1" }),
        row({ id: "d", status: "pending", project_id: "p-1" }),
      ],
      names,
    );
    expect(out.totalTasks).toBe(3);
    expect(out.projects).toHaveLength(1);
    expect(out.projects[0].tasks.map((t) => t.id)).toEqual(["a", "b"]);
    expect(out.workflows[0].tasks.map((t) => t.id)).toEqual(["c"]);
  });

  it("orders containers by how loaded they are, and tolerates a container it has no name for", () => {
    const out = groupInProgress(
      [
        row({ id: "a", status: "in_progress", project_id: "p-1" }),
        row({ id: "b", status: "in_progress", project_id: "p-2" }),
        row({ id: "c", status: "in_progress", project_id: "p-2" }),
      ],
      names,
    );
    expect(out.projects.map((c) => c.id)).toEqual(["p-2", "p-1"]);
    // p-2 的名字不在名单里 —— 留 null，绝不回落到 UUID。
    expect(out.projects[0].title).toBeNull();
    expect(out.projects[1].title).toBe("Alpha");
  });

  it("never invents a container for a task with no container id", () => {
    const out = groupInProgress(
      [row({ id: "a", status: "in_progress", project_id: null, workflow_id: null })],
      names,
    );
    expect(out.projects).toHaveLength(0);
    expect(out.workflows).toHaveLength(0);
    expect(out.totalTasks).toBe(1);
  });
});

describe("buildContainerHistory", () => {
  const stat = (id: string, done: number, rejected = 0, open = 0) => ({
    container_id: id,
    title: id.toUpperCase(),
    done,
    submitted: 0,
    rejected,
    open,
  });

  /**
   * 这张卡的输入是**聚合表**，不是任务表：一个本周干完 7 件、此刻空闲的容器
   * 必须出现在历史卡上。"在跑"是另一张卡的事 —— 用它在跑与否过滤历史，就是
   * 把历史藏起来。
   */
  it("lists containers from the aggregate alone, running or not", () => {
    const out = buildContainerHistory([stat("p-idle", 7), stat("p-busy", 3)]);
    expect(out.rows.map((r) => r.id)).toEqual(["p-idle", "p-busy"]);
    expect(out.rows[0].window).toEqual({ done: 7, submitted: 0, rejected: 0, open: 0 });
    // 历史行不带任务行 —— 任务清单属于实时卡。
    expect(out.rows[0].tasks).toEqual([]);
  });

  it("breaks a done tie by rejections, then by title, then by id", () => {
    const out = buildContainerHistory([
      { ...stat("p-b", 2), title: "Beta" },
      { ...stat("p-a", 2, 1), title: "Alpha" },
      { ...stat("p-c", 2), title: null },
    ]);
    expect(out.rows.map((r) => r.id)).toEqual(["p-a", "p-b", "p-c"]);
  });

  /** 空窗口与"拉不到"是两件事：一个画空态文案，一个画「—」+ 重试。 */
  it("returns nothing for unknown stats and nothing for an empty window", () => {
    expect(buildContainerHistory(null)).toEqual({ rows: [], truncatedBy: 0 });
    expect(buildContainerHistory([])).toEqual({ rows: [], truncatedBy: 0 });
  });

  /** 超出上限要报数，不能静默截断 —— 被藏起来的容器没人知道存在过。 */
  it("caps the card but reports how many were left out", () => {
    const many = Array.from({ length: 11 }, (_, i) => stat(`p-${i}`, 11 - i));
    const out = buildContainerHistory(many, 8);
    expect(out.rows).toHaveLength(8);
    expect(out.truncatedBy).toBe(3);
    expect(out.rows[0].id).toBe("p-0");
  });

  /**
   * 聚合表只给容器 id，名字得由调用方翻。翻不出来的容器整行不画 —— 一行
   * 写着「Unknown container」的数字不是事实，是"我这儿少了个名字"。
   */
  it("names the containers it can, and drops the ones it cannot", () => {
    const out = buildContainerHistory(
      [stat("p-known", 3), stat("p-foreign", 5)],
      undefined,
      (id) => (id === "p-known" ? "Alpha" : null),
    );
    expect(out.rows.map((r) => r.id)).toEqual(["p-known"]);
    expect(out.rows[0].title).toBe("Alpha");
  });
});

describe("buildBotRows", () => {
  const agents = [
    { instance_id: "i-idle", name: "Zeta" },
    { instance_id: "i-working", name: "Alpha", avatar: "a.png" },
  ];

  it("puts working bots first and keeps an unknown start as null", () => {
    const rows = buildBotRows({ agents, workingSince: { "i-working": null }, tokens: {}, worked: {} });
    expect(rows.map((r) => r.instanceId)).toEqual(["i-working", "i-idle"]);
    expect(rows[0]).toMatchObject({ working: true, workingSince: null, avatar: "a.png" });
    expect(rows[1]).toMatchObject({ working: false, workingSince: null });
  });

  it("keeps a bot's token source in 'loading' until its own stats land", () => {
    const rows = buildBotRows({ agents, workingSince: {}, tokens: { "i-idle": okSource(42) }, worked: {} });
    expect(rows.find((r) => r.instanceId === "i-idle")?.tokens).toEqual(okSource(42));
    expect(rows.find((r) => r.instanceId === "i-working")?.tokens.state).toBe("loading");
  });
});

describe("sumWorked", () => {
  const agent = { instance_id: "i", name: "n" };

  it("sums the weekly working time of every bot", () => {
    const rows = buildBotRows({
      agents: [agent, { instance_id: "j", name: "m" }],
      workingSince: {},
      tokens: {},
      worked: { i: okSource(3_600_000), j: okSource(1_800_000) },
    });
    expect(sumWorked(rows)).toEqual(okSource(5_400_000));
  });

  /**
   * 一只 bot 的账本拉不到，合计就不能给数：`0` 会让人以为这周真没干活，
   * 而这正是"取不到 ≠ 0"要挡的东西。
   */
  it("refuses a total when one bot's ledger is unavailable", () => {
    const rows = buildBotRows({
      agents: [agent, { instance_id: "j", name: "m" }],
      workingSince: {},
      tokens: {},
      worked: { i: okSource(3_600_000), j: failedSource<number>("503") },
    });
    expect(sumWorked(rows)).toEqual({ state: "unavailable", data: null, error: "partial" });
  });

  it("stays loading while any bot's ledger is still loading", () => {
    const rows = buildBotRows({
      agents: [agent],
      workingSince: {},
      tokens: {},
      worked: { i: loadingSource<number>() },
    });
    expect(sumWorked(rows).state).toBe("loading");
  });

  /** 没有账本的 bot（新装、从没跑过）是**真的 0**，不是未知。 */
  it("counts a bot with an ok zero as zero, not as unknown", () => {
    const rows = buildBotRows({
      agents: [agent],
      workingSince: {},
      tokens: {},
      worked: { i: okSource(0) },
    });
    expect(sumWorked(rows)).toEqual(okSource(0));
  });
});

describe("sumTokens", () => {
  const agent = { instance_id: "i", name: "n" };

  it("sums known bots", () => {
    const rows = buildBotRows({ agents: [agent], workingSince: {}, tokens: { i: okSource(7) }, worked: {} });
    expect(sumTokens(rows)).toEqual(okSource(7));
  });

  it("refuses to add a total when one bot's number is unknown", () => {
    const rows = buildBotRows({ agents: [agent], workingSince: {}, tokens: { i: failedSource(0) }, worked: {} });
    expect(sumTokens(rows).state).toBe("unavailable");
    expect(sumTokens(rows).data).toBeNull();
  });

  it("stays loading while any bot is still loading", () => {
    const rows = buildBotRows({ agents: [agent], workingSince: {}, tokens: { i: loadingSource<number>() }, worked: {} });
    expect(sumTokens(rows).state).toBe("loading");
  });
});