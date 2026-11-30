/**
 * SettingsCard — docs 右侧面板的统一卡片外壳。
 *
 * 从 `DocSettingsPanel` 里抽出来的原因只有一个：信息卡片（`DocInfoCard`）
 * 是第二张卡片，而外壳（`ListBox` + 默认展开的 `ExpandableRow` + 发丝线
 * 分隔的内嵌正文）必须与它旁边那张一模一样。抽成组件而不是复制一份类名，
 * 是为了让「折叠体长什么样」只有一个定义 —— 卡片标题栏与中间内容列的头部
 * 横线对齐这件事，靠的是 `--ui-list-header-h` / `--tab-*` 这套 token，改一
 * 处就够。
 */

import { useState } from "react";
import { ExpandableRow, ListBox } from "../../components/common/list";

export function SettingsCard({
  title,
  bodyClassName = "rounded-b-md border-t border-border-divider bg-panel-inset px-3 py-3",
  children,
}: {
  title: string;
  bodyClassName?: string;
  children: React.ReactNode;
}) {
  const [open, setOpen] = useState(true);
  return (
    <ListBox dividers={false}>
      <ExpandableRow
        open={open}
        onToggle={() => setOpen((v) => !v)}
        title={title}
        ariaLabel={title}
        bodyClassName={bodyClassName}
      >
        {children}
      </ExpandableRow>
    </ListBox>
  );
}
