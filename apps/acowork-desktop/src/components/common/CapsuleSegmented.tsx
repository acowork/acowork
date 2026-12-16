/**
 * CapsuleSegmented — 胶囊分段选择器（应用内唯一实现）。
 *
 * 外观 = 一个半透明胶囊轨道（`SEGMENTED_TRACK_CN`），轨道里并排放 2–3 个
 * 选项，当前项抬起成实底胶囊；未选中项是轨道上的文字。参考实现是右侧栏的
 * 「工作区 / 文档库」切换。
 *
 * 为什么抽出来：同一个控件此前在不同面板里手写了五份（右侧栏 tab、工作区/
 * 文档库来源、PM 卡片/列表、workflow 编辑/运行、文档 ACL 三态），而且分成
 * 两派外观 —— 一派是「轨道 + 白胶囊」，另一派是「紫色实心按钮并排」，同一
 * 个手势在不同面板里长得像两个控件。样式 token 在 `lib/ui-styles.ts`，这里
 * 只做结构与语义。
 *
 * 语义可选用三种，按宿主场景选，不要为此发明新角色：
 * - `tab`    分栏内容切换（决定下面显示什么）；
 * - `radio`  一个值的三态/多态选择（写进草稿、点 Save 才提交）；
 * - `toggle` 视图形态开关（卡片/列表），语义上是按下状态而非选中值。
 */

import type { ReactNode } from "react";
import { cn } from "../../lib/utils";
import {
  SEGMENTED_OPTION_ACTIVE_CN,
  SEGMENTED_OPTION_IDLE_CN,
  SEGMENTED_TRACK_CN,
  segmentedOptionCn,
  type SegmentedSize,
} from "../../lib/ui-styles";

export type CapsuleSegmentedSemantics = "tab" | "radio" | "toggle";

export interface CapsuleSegmentedItem<K extends string> {
  key: K;
  label: ReactNode;
  /** 文字前的图标（已是可渲染节点，尺寸由调用方给）。 */
  icon?: ReactNode;
  /** 悬停提示；无图标时是给缩略标签的唯一说明。 */
  title?: string;
  /** 需要被测试直接选中的站点用它，而不是靠文案匹配。 */
  testId?: string;
}

interface CapsuleSegmentedProps<K extends string> {
  items: readonly CapsuleSegmentedItem<K>[];
  value: K;
  onChange: (key: K) => void;
  /** 轨道的可访问名（无可见 label 时必须给）。 */
  ariaLabel: string;
  semantics?: CapsuleSegmentedSemantics;
  size?: SegmentedSize;
  /** 整组不可用：只呈现当前值，点击无效。 */
  disabled?: boolean;
  /** 选项均分轨道宽度（填满宿主的 ACL 三态选择）；默认按内容宽。 */
  grow?: boolean;
  /** 轨道上的附加类（间距、外边距等位置修饰）。 */
  className?: string;
}

export function CapsuleSegmented<K extends string>({
  items,
  value,
  onChange,
  ariaLabel,
  semantics = "tab",
  size = "sm",
  disabled = false,
  grow = false,
  className,
}: CapsuleSegmentedProps<K>) {
  const trackRole =
    semantics === "tab" ? "tablist" : semantics === "radio" ? "radiogroup" : "group";

  // 三种语义共用同一套选中样式，只换角色与状态属性：视觉一致、语义归宿主。
  const stateProps = (active: boolean) =>
    semantics === "tab"
      ? { role: "tab" as const, "aria-selected": active }
      : semantics === "radio"
        ? { role: "radio" as const, "aria-checked": active }
        : { "aria-pressed": active };

  return (
    <div role={trackRole} aria-label={ariaLabel} className={cn(SEGMENTED_TRACK_CN, className)}>
      {items.map((item) => {
        const active = item.key === value;
        return (
          <button
            key={item.key}
            type="button"
            {...stateProps(active)}
            {...(item.testId ? { "data-testid": item.testId } : {})}
            {...(item.title ? { title: item.title } : {})}
            disabled={disabled}
            onClick={() => onChange(item.key)}
            className={cn(
              segmentedOptionCn(size, grow),
              active
                ? SEGMENTED_OPTION_ACTIVE_CN
                : // 禁用态不吃 hover 变色 —— 整组只呈现当前值，不暗示可点。
                  disabled
                  ? "text-text-tertiary"
                  : SEGMENTED_OPTION_IDLE_CN,
              disabled && "cursor-not-allowed opacity-60",
            )}
          >
            {item.icon}
            {item.label}
          </button>
        );
      })}
    </div>
  );
}
