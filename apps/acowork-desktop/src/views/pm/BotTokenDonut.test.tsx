/**
 * BotTokenDonut —— Dashboard「Bot workload」饼图的契约。
 *
 * 钉住三件事：
 *  1. 扇区按共 fullset 合计算占比（分母是 `totalTokens`，不是当页合计）；
 *  2. 超过 20 只 bot 时饼图只有 20 片 + 一片「其他」，翻页不动它；
 *  3. 翻页按钮只是把「要哪一页」交给调用方（服务端切页），自己不留页码。
 */
import { describe, expect, it, vi, afterEach } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string, opts?: Record<string, unknown>) =>
    opts ? `${key}:${String(opts.count ?? "")}` : key }),
}));

import { BotTokenDonut } from "./BotTokenDonut";
import type { BotLegendRow } from "../../lib/dashboard/botWorkload";

afterEach(cleanup);

function row(instanceId: string, tokens: number, workedMs = 0): BotLegendRow {
  return { instanceId, name: instanceId.toUpperCase(), tokens, workedMs };
}

const durationLabel = (ms: number) => `${ms}ms`;

/** 饼图自己的扇区（翻页图标也是 `<svg><path>`，不能按整棵 DOM 数）。 */
const pieSlices = (container: HTMLElement) =>
  Array.from(container.querySelectorAll('svg[role="img"] path'));

describe("BotTokenDonut", () => {
  it("sizes each slice by its share of the whole set", () => {
    const rows = [row("a", 750), row("b", 250)];
    const { container } = render(
      <BotTokenDonut
        rows={rows}
        top={rows}
        total={rows.length}
        totalTokens={1000}
        page={0}
        pageCount={1}
        onPageChange={() => {}}
        onSelectBot={() => {}}
        durationLabel={durationLabel}
      />,
    );
    expect(pieSlices(container)).toHaveLength(2);
    expect(screen.getByTestId("pm-dashboard-bot-tokens-a").textContent).toBe("750");
    // 750 / 1000 = 75.0%
    expect(screen.getByTestId("pm-dashboard-bot-history-a").textContent).toContain("75.0%");
    expect(screen.getByTestId("pm-dashboard-bot-history-b").textContent).toContain("25.0%");
  });

  it("draws 20 slices + one 'other' and keeps the pie when the page changes", () => {
    const all = Array.from({ length: 25 }, (_, i) => row(`b${i}`, 1000 - i * 10));
    const top = all.slice(0, 20);
    const props = {
      top,
      total: all.length,
      totalTokens: all.reduce((s, r) => s + r.tokens, 0),
      onSelectBot: () => {},
      durationLabel,
    };

    const first = render(
      <BotTokenDonut {...props} rows={top} page={0} pageCount={2} onPageChange={() => {}} />,
    );
    expect(pieSlices(first.container)).toHaveLength(21);
    expect(screen.getAllByTestId(/pm-dashboard-bot-history-/)).toHaveLength(20);
    expect(screen.getByTestId("pm-dashboard-bot-token-other").textContent).toContain(
      "pm.home.botTokenOther:5",
    );
    expect(screen.getByText("1/2")).toBeTruthy();
    expect(
      (screen.getByLabelText("pm.board.pagePrev") as HTMLButtonElement).disabled,
    ).toBe(true);

    const onPageChange = vi.fn();
    first.rerender(
      <BotTokenDonut
        {...props}
        rows={all.slice(20)}
        page={1}
        pageCount={2}
        onPageChange={onPageChange}
      />,
    );
    // 第 2 页只有 5 行图例，饼图仍是同样的 21 片。
    expect(screen.getAllByTestId(/pm-dashboard-bot-history-/)).toHaveLength(5);
    expect(pieSlices(first.container)).toHaveLength(21);

    fireEvent.click(screen.getByLabelText("pm.board.pagePrev"));
    expect(onPageChange).toHaveBeenCalledWith(0);
  });

  it("highlights the hovered bot's legend row", () => {
    const rows = [row("a", 900), row("b", 100)];
    render(
      <BotTokenDonut
        rows={rows}
        top={rows}
        total={rows.length}
        totalTokens={1000}
        page={0}
        pageCount={1}
        onPageChange={() => {}}
        onSelectBot={() => {}}
        durationLabel={durationLabel}
      />,
    );
    fireEvent.mouseEnter(screen.getByTestId("pm-dashboard-bot-history-a"));
    expect(screen.getByTestId("pm-dashboard-bot-history-a").className).toContain("bg-surface-hover");
  });

  /** 图例行就是 bot 清单的一行：点它 = 打开那只 bot 的聊天。行必须是按钮
   *  （键盘可达），且回调拿到的是那一行的 instanceId。 */
  it("hands the clicked legend row's bot id to onSelectBot", () => {
    const rows = [row("a", 900), row("b", 100)];
    const onSelectBot = vi.fn();
    render(
      <BotTokenDonut
        rows={rows}
        top={rows}
        total={rows.length}
        totalTokens={1000}
        page={0}
        pageCount={1}
        onPageChange={() => {}}
        onSelectBot={onSelectBot}
        durationLabel={durationLabel}
      />,
    );
    const rowB = screen.getByTestId("pm-dashboard-bot-history-b");
    expect(rowB.tagName).toBe("BUTTON");
    fireEvent.click(rowB);
    expect(onSelectBot).toHaveBeenCalledWith("b");
  });
});
