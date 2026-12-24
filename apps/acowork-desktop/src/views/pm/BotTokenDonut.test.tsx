/**
 * BotTokenDonut —— Dashboard「Bot workload」饼图的契约。
 *
 * 钉住三件事：
 *  1. **取不到 ≠ 0**：拉不到 token 统计的 bot 不进饼图，它那一行画「—」，
 *     并在图例下写明有几个 bot 缺统计（占比只覆盖有统计的 bot）；
 *  2. **占比按累计 token 算**，且按占比降序排在图例前面；
 *  3. 悬停扇区 / 图例行互相高亮 —— 饼图与图例是同一份数据的两个画法。
 */
import { describe, expect, it, vi, afterEach } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string, opts?: Record<string, unknown>) =>
    opts ? `${key}:${String(opts.count ?? "")}` : key }),
}));

import { BotTokenDonut } from "./BotTokenDonut";
import { okSource, failedSource, loadingSource, type BotRow } from "../../lib/dashboard/types";

afterEach(cleanup);

function row(partial: Partial<BotRow> & { instanceId: string }): BotRow {
  return {
    name: partial.instanceId,
    avatar: null,
    version: null,
    builtinAvatarId: null,
    working: false,
    workingSince: null,
    tokens: okSource(0),
    workedMs: okSource(0),
    ...partial,
  } as BotRow;
}

const durationLabel = (ms: number) => `${ms}ms`;

/** 饼图自己的扇区（翻页图标也是 `<svg><path>`，不能按整棵 DOM 数）。 */
const pieSlices = (container: HTMLElement) =>
  Array.from(container.querySelectorAll('svg[role="img"] path'));

describe("BotTokenDonut", () => {
  it("draws one slice per bot with known tokens, sized by its share", () => {
    const { container } = render(
      <BotTokenDonut
        rows={[row({ instanceId: "a", name: "A", tokens: okSource(750) }), row({ instanceId: "b", name: "B", tokens: okSource(250) })]}
        durationLabel={durationLabel}
      />,
    );
    expect(container.querySelectorAll("svg path")).toHaveLength(2);
    expect(screen.getByTestId("pm-dashboard-bot-tokens-a").textContent).toBe("750");
    // 750 / 1000 = 75.0%
    expect(screen.getByTestId("pm-dashboard-bot-history-a").textContent).toContain("75.0%");
    expect(screen.getByTestId("pm-dashboard-bot-history-b").textContent).toContain("25.0%");
  });

  it("keeps a bot without stats out of the pie and marks it '—'", () => {
    const { container } = render(
      <BotTokenDonut
        rows={[
          row({ instanceId: "a", name: "A", tokens: okSource(1000) }),
          row({ instanceId: "b", name: "B", tokens: failedSource<number>("nope") }),
          row({ instanceId: "c", name: "C", tokens: loadingSource<number>() }),
        ]}
        durationLabel={durationLabel}
      />,
    );
    expect(container.querySelectorAll("svg path")).toHaveLength(1);
    expect(screen.getByTestId("pm-dashboard-bot-tokens-b").textContent).toBe("—");
    expect(screen.getByTestId("pm-dashboard-bot-tokens-c").textContent).toBe("—");
    // 两个 bot 的统计缺失 —— 占比只覆盖有统计的那些，必须写出来。
    expect(screen.getByText(/pm\.home\.botTokenPartial:2/)).toBeTruthy();
  });

  it("sorts the legend by share, and highlights the hovered bot", () => {
    render(
      <BotTokenDonut
        rows={[
          row({ instanceId: "a", name: "A", tokens: okSource(100) }),
          row({ instanceId: "b", name: "B", tokens: okSource(900) }),
        ]}
        durationLabel={durationLabel}
      />,
    );
    const rows = screen.getAllByTestId(/pm-dashboard-bot-history-/);
    expect(rows[0].getAttribute("data-testid")).toBe("pm-dashboard-bot-history-b");

    fireEvent.mouseEnter(screen.getByTestId("pm-dashboard-bot-history-a"));
    expect(screen.getByTestId("pm-dashboard-bot-history-a").className).toContain("bg-surface-hover");
  });

  it("draws 20 slices + one 'other', and pages the legend 20 rows at a time", () => {
    const rows = Array.from({ length: 25 }, (_, i) =>
      row({
        instanceId: `b${i}`,
        name: `B${String(i).padStart(2, "0")}`,
        tokens: okSource(1000 - i * 10),
      }),
    );
    const { container } = render(
      <BotTokenDonut rows={rows} durationLabel={durationLabel} />,
    );

    // 21 片：前 20 名 + 合并了其余 5 只的「其他」。
    expect(pieSlices(container)).toHaveLength(21);
    expect(screen.getByTestId("pm-dashboard-bot-token-other").textContent).toContain(
      "pm.home.botTokenOther:5",
    );

    // 第一页 20 行 + 页码。
    expect(screen.getAllByTestId(/pm-dashboard-bot-history-/)).toHaveLength(20);
    expect(screen.getByText("1/2")).toBeTruthy();
    expect(
      (screen.getByLabelText("pm.board.pagePrev") as HTMLButtonElement).disabled,
    ).toBe(true);

    fireEvent.click(screen.getByLabelText("pm.board.pageNext"));
    expect(screen.getAllByTestId(/pm-dashboard-bot-history-/)).toHaveLength(5);
    expect(screen.getByText("2/2")).toBeTruthy();
    // 翻页不动饼图：扇区数还是 21。
    expect(pieSlices(container)).toHaveLength(21);
  });
});
