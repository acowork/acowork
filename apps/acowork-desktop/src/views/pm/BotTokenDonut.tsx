/**
 * Dashboard「Bot workload」卡里的 per-bot token 饼图 + 图例。
 *
 * 之前那张卡是一张三列表格（bot / 本周工时 / 累计 token），三列摊在一张宽卡
 * 里，中间空一大片 —— 宽是浪费的，而"谁吃掉最多 token"恰恰是这张卡最该
 * 回答的问题。所以这里改成一张饼图（与 Agent Status 的 per-model token 饼图
 * 同一套几何，见 `lib/pie`）+ 图例：
 *
 * - 扇区 = 累计 token 的占比（度量与 Status 面板一致：input + output）；
 * - 图例行 = 每个 bot 的一行：色点 / 名字 / 占比 / 本周工时 / 累计 token；
 * - 饼图占左侧一栏（宽度按卡片比例给，上限 230px），**垂直居中**、随卡片
 *   一起变大 —— 缩在角上的小饼图既看不清分段，也压不住这张卡；
 * - 图例列数由**图例自己的宽度**决定（容器查询），不是窗口宽度：卡片是
 *   12 栏里的一格，窗口很宽不代表图例那一格也宽。两列塞不下时会挤成
 *   叠字（名字被压没、两个数字列撞在一起），所以按图例宽度决定分不分栏。
 *
 * 口径与排序都在 `lib/dashboard/botTokens.ts`（纯函数），这一层只负责画。
 */
import { useState } from "react";
import { useTranslation } from "../../i18n/useTranslation";
import { COUNT_BADGE_BASE_CN } from "../../components/common/sidebarCountBadge";
import { cn } from "../../lib/utils";
import { slicePath } from "../../lib/pie";
import { formatTokens } from "../../lib/dashboard/tokens";
import { buildBotTokenPie, type BotTokenSlice } from "../../lib/dashboard/botTokens";
import type { BotRow } from "../../lib/dashboard/types";

interface BotTokenDonutProps {
  rows: ReadonlyArray<BotRow>;
  /** 本周工时的文案（调用方已经绑好了 i18n，这里只管画）。 */
  durationLabel: (ms: number) => string;
}

/** 图例里三个数字列的宽度（表头与数据行必须一致，否则两行对不齐）。 */
const SHARE_COL_CN = "w-10 shrink-0 text-right";
const WEEK_COL_CN = "w-20 shrink-0 text-right";
const TOKENS_COL_CN = "w-16 shrink-0 text-right";
/** 图例窄到放不下"本周工时"这一列时整列隐去（次要口径，先保占比与 token）。 */
const WEEK_HIDE_CN = "@max-[320px]:hidden";

export function BotTokenDonut({ rows, durationLabel }: BotTokenDonutProps) {
  const { t } = useTranslation();
  const [hovered, setHovered] = useState<string | null>(null);
  const { slices, geo, missing, columns } = buildBotTokenPie(rows);
  const drawn = slices.filter((s) => s.sliced);

  const legendRow = (e: BotTokenSlice) => (
    <div
      key={e.row.instanceId}
      data-testid={`pm-dashboard-bot-history-${e.row.instanceId}`}
      className={cn(
        "flex items-center gap-2 rounded-md px-1 py-0.5",
        hovered === e.row.instanceId && "bg-surface-hover",
      )}
      onMouseEnter={() => setHovered(e.row.instanceId)}
      onMouseLeave={() => setHovered(null)}
    >
      <span
        className="h-2 w-2 shrink-0 rounded-full"
        style={{ backgroundColor: e.color }}
        aria-hidden
      />
      <span className="min-w-0 flex-1 truncate text-xs text-text-primary">{e.row.name}</span>
      <span className={cn(SHARE_COL_CN, "font-mono text-10 text-text-tertiary")}>
        {e.sharePct == null ? "—" : `${e.sharePct.toFixed(1)}%`}
      </span>
      <span
        className={cn(WEEK_COL_CN, WEEK_HIDE_CN)}
        data-testid={`pm-dashboard-bot-worked-${e.row.instanceId}`}
      >
        <span className={cn(COUNT_BADGE_BASE_CN, "bg-surface-hover text-text-secondary")}>
          {e.row.workedMs.state === "ok" ? durationLabel(e.row.workedMs.data ?? 0) : "—"}
        </span>
      </span>
      <span
        className={TOKENS_COL_CN}
        data-testid={`pm-dashboard-bot-tokens-${e.row.instanceId}`}
      >
        <span className={cn(COUNT_BADGE_BASE_CN, "bg-surface-hover text-text-tertiary")}>
          {e.value == null ? "—" : formatTokens(e.value)}
        </span>
      </span>
    </div>
  );

  return (
    <div className="flex items-stretch gap-4 px-2 py-3">
      <div className="flex w-[42%] max-w-[230px] min-w-[150px] shrink-0 flex-col items-center justify-center gap-2">
        {drawn.length > 0 ? (
          <svg
            viewBox="0 0 42 42"
            className="aspect-square w-full max-w-[230px]"
            role="img"
            aria-label={t("pm.home.botTokenShare")}
            onMouseLeave={() => setHovered(null)}
          >
            {drawn.map((e, i) => (
              <path
                key={e.row.instanceId}
                d={slicePath(geo[i].start, geo[i].sweep)}
                fill={e.color}
                stroke="var(--color-modal-surface)"
                strokeWidth="0.3"
                opacity={hovered == null || hovered === e.row.instanceId ? 1 : 0.4}
                onMouseEnter={() => setHovered(e.row.instanceId)}
                style={{ cursor: "pointer", transition: "opacity 120ms" }}
              />
            ))}
          </svg>
        ) : null}
        {missing > 0 ? (
          <div className="text-center text-10 text-text-tertiary">
            {t("pm.home.botTokenPartial", { count: missing })}
          </div>
        ) : null}
      </div>

      <div className="@container min-w-0 flex-1">
        <div
          className={cn(
            "grid gap-x-6",
            columns.length > 1 && "@min-[560px]:grid-cols-2",
          )}
        >
          {columns.map((column, ci) => (
            <div key={ci} className="min-w-0">
              {/* 表头每列一份：两列并排时各自对齐自己那列的数字；
                  图例窄到只有一列时，第二份表头会插在列表中间 —— 那时
                  把它藏掉（列宽不够，本来也不该分列）。 */}
              <div
                className={cn(
                  "flex items-center gap-2 border-b border-border-divider/40 px-1 pb-1 text-10 text-text-tertiary",
                  ci > 0 && "@max-[559px]:hidden",
                )}
              >
                <span className="min-w-0 flex-1">{t("pm.home.colBot")}</span>
                <span className={SHARE_COL_CN}>{t("pm.home.botTokenShareCol")}</span>
                <span className={cn(WEEK_COL_CN, WEEK_HIDE_CN)}>{t("pm.home.colWeek")}</span>
                <span className={TOKENS_COL_CN}>{t("pm.home.colTokens")}</span>
              </div>
              {column.map(legendRow)}
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}
