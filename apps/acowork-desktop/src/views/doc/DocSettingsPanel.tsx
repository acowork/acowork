/**
 * DocSettingsPanel — docs 视图右侧设置面板。
 *
 * Shell: RightSettingsShell（与 PM 同构）。内容分区用 Settings dialog 的
 * SettingsSection / SettingsBlock，不再用 ExpandableRow 手风琴卡。
 *
 * - 信息：选中项（文档库 / 目录 / 文件）的名称、图标、描述与事实行
 * - 权限：树选中节点的访问权限编辑（设计 §9，仅选中节点时挂载）
 * - 回收站、服务状态：标题栏 trailing 动作
 */

import { useState } from "react";
import { Trash2 } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { interactiveHover } from "../../lib/ui-styles";
import { RightSettingsShell } from "../../components/layout/RightSettingsShell";
import {
  SettingsBlock,
  SettingsSection,
} from "../../components/settings/SettingsSection";
import { useDocHealthStore } from "../../stores/doc/healthStore";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import { DocInfoCard } from "./DocInfoCard";
import { DocPermissionsCard } from "./DocPermissionsCard";
import { DocVectorIndexCard } from "./DocVectorIndexCard";
import { TrashDialog } from "./TrashDialog";

interface DocSettingsPanelProps {
  width: number;
  onResizeStart?: (e: React.MouseEvent) => void;
  onClose: () => void;
  /** Rendered inside the hover drawer: the drawer owns the geometry, so the
   *  panel fills it instead of bringing its own gutter and resize handle
   *  (see `RightPanelDrawer.tsx`). */
  overlay?: boolean;
}

export function DocSettingsPanel({ width, onResizeStart, onClose, overlay = false }: DocSettingsPanelProps) {
  const { t } = useTranslation();
  const [trashOpen, setTrashOpen] = useState(false);
  const healthy = useDocHealthStore((s) => s.healthy);
  const selectedNode = useDocTreeStore((s) => s.selectedNode);

  return (
    <>
      <RightSettingsShell
        width={width}
        title={t("doc.settingsPanel.title")}
        trailing={
          <>
            <button
              type="button"
              disabled={healthy === false}
              onClick={() => setTrashOpen(true)}
              title={t("doc.trash")}
              aria-label={t("doc.settingsPanel.openTrash")}
              className={cn(
                "flex h-8 w-8 items-center justify-center rounded-lg text-text-secondary transition-colors hover:text-text-primary disabled:cursor-not-allowed disabled:opacity-40",
                interactiveHover,
              )}
            >
              <Trash2 className="h-3.5 w-3.5" aria-hidden />
            </button>
            <ServiceStatusButton />
          </>
        }
        onClose={onClose}
        onResizeStart={onResizeStart}
        overlay={overlay}
      >
        <DocInfoCard />

        <DocVectorIndexCard />

        {selectedNode && (
          <SettingsSection title={t("doc.settingsPanel.permissions")}>
            <SettingsBlock>
              <DocPermissionsCard
                kind={selectedNode.kind}
                id={selectedNode.id}
                name={selectedNode.name}
              />
            </SettingsBlock>
          </SettingsSection>
        )}
      </RightSettingsShell>

      <TrashDialog open={trashOpen} onClose={() => setTrashOpen(false)} disabled={healthy === false} />
    </>
  );
}

/** 服务状态 — 标题栏上的色点：颜色是健康，点击重试。 */
function ServiceStatusButton() {
  const { t } = useTranslation();
  const healthy = useDocHealthStore((s) => s.healthy);
  const checking = useDocHealthStore((s) => s.checking);
  const check = useDocHealthStore((s) => s.check);

  const state =
    healthy === true
      ? { label: t("doc.settingsPanel.serviceOnline"), dot: "bg-ok-solid" }
      : healthy === false
        ? { label: t("doc.settingsPanel.serviceOffline"), dot: "bg-danger-solid" }
        : { label: t("doc.settingsPanel.serviceUnknown"), dot: "bg-loading" };

  return (
    <button
      type="button"
      disabled={checking}
      onClick={() => void check()}
      title={state.label}
      aria-label={`${t("doc.settingsPanel.service")}: ${state.label}`}
      className={cn(
        "flex h-8 w-8 items-center justify-center rounded-lg disabled:opacity-40",
        interactiveHover,
      )}
    >
      <span
        className={cn("h-2 w-2 rounded-full", state.dot, checking && "animate-pulse")}
        aria-hidden
      />
    </button>
  );
}
