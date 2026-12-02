import { NavButton } from "../common/NavButton";
import { railWidthClass } from "./layoutGeometry";
import { OutlineSettingsIcon, FilledSettingsIcon } from "../common/SettingsIcon";
import { OutlineDatabaseIcon, FilledDatabaseIcon } from "../common/DatabaseIcon";
import { OutlineFolderOpenIcon, FilledFolderOpenIcon } from "../common/FolderOpenIcon";
import { OutlineGaugeIcon, FilledGaugeIcon } from "../common/GaugeIcon";
import { OutlineBugIcon, FilledBugIcon } from "../common/BugIcon";
import { ListChecks } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { memoryTabAvailable } from "./rightPanelGate";
import type { PanelTab } from "../../stores/layoutStore";

interface RightNavBarProps {
  activeTab: PanelTab;
  onTabChange: (tab: PanelTab) => void;
  agentRunning: boolean;
  collapsed: boolean;
  /** ADR-101: `memory_service.ready` from the Gateway. The memory tile needs
   *  the standalone service, not just a running agent — without it every
   *  panel request answers 503. Unknown (never read) counts as false. */
  memoryServiceReady: boolean;
  /** The agent's memory MCP switch. `false` removes the tile outright: the
   *  panel shows what that server's tools write, so an agent that cannot reach
   *  it has an empty memory to look at. `null` (not read yet) keeps the tile. */
  memoryMcpActive: boolean | null;
  /**
   * The tab the hover drawer is previewing, or `null`. Only meaningful while
   * `collapsed` — it lights the tile whose floating panel is on screen, so the
   * rail and the drawer never disagree about which one is "open".
   */
  drawerTab?: PanelTab | null;
  /** Pointer rested onto a tile. The rail's owner decides whether that earns
   *  a drawer (layout/useRightPanelDrawer.ts) — the rail only reports. */
  onTabHover?: (tab: PanelTab) => void;
  /** Pointer left the rail as a whole. */
  onHoverEnd?: () => void;
  /**
   * Tasks in this session's list that are waiting for the human to review
   * them (`useTaskReviewBadge`). The tasks tile wears it as a dot — except
   * while that panel is the one on screen, because then the approval buttons
   * are already in front of you.
   */
  reviewBadge?: number;
}

interface NavItem {
  tab: PanelTab;
  i18nKey: string;
  show: boolean;
}

// Every tab paints its own icon below (a shared Outline/Filled pair whose
// `fill="currentColor"` state is masked so the glyph keeps its internal
// lines). There is deliberately no generic `icon` slot: the last one — lucide
// `Wrench` for the removed `tools` tab — was the only tab that used it, and a
// fill-only lucide glyph cannot express the active state consistently with
// the rest of the rail.

export function RightNavBar({ activeTab, onTabChange, agentRunning, collapsed, memoryServiceReady, memoryMcpActive, drawerTab = null, onTabHover, onHoverEnd, reviewBadge = 0 }: RightNavBarProps) {
  const { t } = useTranslation();

  const items: NavItem[] = [
    // workspace uses the shared FilledFolderOpenIcon/OutlineFolderOpenIcon
    // so the filled state preserves the open-folder seam via SVG mask (a
    // naïve `fill="currentColor"` on lucide's single self-intersecting
    // path collapses both lids into one solid blob, losing the "open"
    // visual). `icon` is intentionally omitted.
    { tab: "workspace", i18nKey: "rightPanel.workspace", show: agentRunning },
    // status uses the shared FilledGaugeIcon/OutlineGaugeIcon so the
    // filled state preserves the needle via SVG mask. Lucide's Activity
    // (heartbeat zigzag) had almost no body to fill — it just turned
    // into three small filled triangles, giving a weak selected state.
    // Gauge has a solid half-disc body that fills cleanly, and the
    // needle is preserved as a negative-space groove. `icon` omitted.
    { tab: "status", i18nKey: "rightPanel.status", show: true },
    // memory uses the shared FilledDatabaseIcon/OutlineDatabaseIcon so the
    // middle disk-separator line stays visible on selection; `icon` is
    // intentionally omitted.
    // ADR-101: memory left the Runtime, so the tile needs the standalone
    // service to be up as well as the agent — otherwise the panel would be a
    // column of 503s. It also needs the memory MCP switched on for this agent
    // (the panel renders what those tools write). `AppLayout` bounces an
    // active memory tab back to status off the same rule
    // (`memoryTabAvailable`).
    {
      tab: "memory",
      i18nKey: "rightPanel.memory",
      show: memoryTabAvailable({ agentRunning, memoryServiceReady, memoryMcpActive }),
    },
    // debug uses the shared FilledBugIcon/OutlineBugIcon so the filled
    // state preserves the central spine line via SVG mask. Without the
    // mask, the spine (M12 20v-9, fully inside the body) would be
    // drowned by `fill="currentColor"` and the bug would lose its
    // segmented look. `icon` is intentionally omitted.
    // ADR-048 follow-up: ADR-048 guards the "agent running but DevMode
    // off" path — the runtime `enable_agent_debug` button is rendered
    // inside the debug tab when `debug_state !== "enabled"`. That branch
    // already implies agentRunning, so gating the nav entry on
    // agentRunning preserves the ADR's intent while removing an empty
    // `noAgentDebug` placeholder when nothing is running.
    { tab: "debug", i18nKey: "rightPanel.debug", show: agentRunning },
    // tasks = 指派给这个 bot 的任务（PM 服务侧的数据，不经 Runtime），
    // 所以不像其余 agent 落地面那样随 agent 停而消失。放在齿轮上一格，
    // 与项目群聊的右侧 rail（齿轮 + 清单）同样的相对位置。
    { tab: "tasks", i18nKey: "rightPanel.tasks", show: true },
    // setup uses the shared FilledSettingsIcon/OutlineSettingsIcon so the
    // center hole is preserved on selection; `icon` is intentionally omitted.
    // Placed last so the settings gear sits at the bottom of the nav rail,
    // visually separated from the content tabs.
    { tab: "setup", i18nKey: "rightPanel.setup", show: agentRunning },
  ];

  return (
    <nav
      className={`flex ${railWidthClass} shrink-0 flex-col items-center gap-2 py-2 dark:border-zinc-800`}
      onMouseLeave={onHoverEnd}
    >
      {items
        .filter((item) => item.show)
        .map(({ tab, i18nKey }, index) => {
          // A tile reads active in two situations: its panel is pinned into
          // the layout, or its panel is floating over it as the hover drawer.
          // The drawer only exists while collapsed, so the two can't overlap.
          const isDrawer = collapsed && drawerTab === tab;
          // ONE flag for both the button tint and the glyph swap. They used to
          // be driven separately (`isActive` for the icons), which left a
          // peeked tile half-lit: accent colour with an outline glyph, so the
          // rail disagreed with the drawer about which panel is on screen.
          const isActive = (!collapsed && activeTab === tab) || isDrawer;
          // The dot is a stand-in for the panel, so it exists only while the
          // panel does not: `isActive` already covers "pinned to the slot" and
          // "floating as the hover drawer".
          const needsReview = tab === "tasks" && !isActive && reviewBadge > 0;
          return (
            <NavButton
              key={tab}
              active={isActive}
              badge={needsReview ? reviewBadge : undefined}
              badgeLabel={t("navBar.pendingReview")}
              onClick={() => onTabChange(tab)}
              // The drawer covers the space to the left of this rail where the
              // tooltip bubble lives, so it is dropped while the drawer is up.
              tooltip={isDrawer ? "" : t(i18nKey)}
              tooltipPosition="left"
              onMouseEnter={onTabHover ? () => onTabHover(tab) : undefined}
              // First button's top edge aligns with the SessionTabBar/RightPanel border-b (~33px)
              className={index === 0 ? "mt-[25px]" : undefined}
            >
              {tab === "setup" ? (
                // Settings gear: use the shared icon so the filled state
                // preserves the center hole via SVG mask (a naïve
                // `fill="currentColor"` would erase the inner circle).
                isActive ? (
                  <FilledSettingsIcon className="h-5 w-5" />
                ) : (
                  <OutlineSettingsIcon className="h-5 w-5" />
                )
              ) : tab === "memory" ? (
                // Database/cylinder: use the shared icon so the filled state
                // preserves the middle disk-separator line via SVG mask (a
                // naïve `fill="currentColor"` would close the open arc into
                // a thin lens shape, erasing the line and flattening the
                // cylinder). The mask carves a thin groove along the arc so
                // the background shows through, restoring the 3D feel.
                isActive ? (
                  <FilledDatabaseIcon className="h-5 w-5" />
                ) : (
                  <OutlineDatabaseIcon className="h-5 w-5" />
                )
              ) : tab === "workspace" ? (
                // Open-folder: use the shared icon so the filled state
                // preserves the front-lid seam via SVG mask. Lucide's
                // FolderOpen is a single self-intersecting path that, when
                // filled, collapses the two lids into one blob and erases
                // the "open" visual. The mask carves grooves along the
                // front-lid top edge and left scoop slant to keep the
                // open-folder silhouette readable in the active state.
                isActive ? (
                  <FilledFolderOpenIcon className="h-5 w-5" />
                ) : (
                  <OutlineFolderOpenIcon className="h-5 w-5" />
                )
              ) : tab === "status" ? (
                // Gauge: use the shared icon so the filled state keeps
                // the needle visible via SVG mask. Lucide's Activity
                // zigzag had no real body to fill (just three little
                // triangles) — Gauge has a solid half-disc that fills
                // cleanly while the needle is carved as negative space.
                isActive ? (
                  <FilledGaugeIcon className="h-5 w-5" />
                ) : (
                  <OutlineGaugeIcon className="h-5 w-5" />
                )
              ) : tab === "tasks" ? (
                // 清单：与项目群聊 rail 的任务 tile 同一个 lucide 字形。
                <ListChecks className="h-5 w-5" />
              ) : tab === "debug" ? (
                // Bug: use the shared icon so the filled state preserves
                // the central spine line via SVG mask. Lucide's Bug spine
                // (M12 20v-9) sits fully inside the body — a naïve fill
                // would drown it and erase the segmented look. The mask
                // carves it as a negative-space groove.
                isActive ? (
                  <FilledBugIcon className="h-5 w-5" />
                ) : (
                  <OutlineBugIcon className="h-5 w-5" />
                )
              ) : null}
            </NavButton>
          );
        })}
    </nav>
  );
}

