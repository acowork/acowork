/**
 * DocsView — doc section content (tree optional + path bar + editor/explorer).
 *
 * Tab chrome lives on GlobalWorkbench (`Docs | Apps | files | apps`).
 * Pass `hideTabBar` when embedded there; standalone still paints a local strip
 * only if explicitly needed (tests / non-clean shells).
 */

import { useEffect } from "react";
import { BookOpen, Loader2, RefreshCw } from "lucide-react";
import { useTranslation } from "../i18n/useTranslation";
import { useDocHealthStore } from "../stores/doc/healthStore";
import { useDocTreeStore } from "../stores/doc/treeStore";
import { useDocRequestStore } from "../stores/doc/requestStore";
import { DocTreeSidebar } from "./doc/DocTreeSidebar";
import { CAPSULE_PANE_CN } from "../components/common/capsule";
import { cn } from "../lib/utils";
import { DocEditor } from "./doc/DocEditor";
import { DocPathBar } from "./doc/DocPathBar";
import { DOC_ROOT_DIR_ID } from "../lib/doc-types";
import { useDragResize } from "../hooks/useDragResize";
import { SplitHandle } from "../components/common/SplitHandle";

export function DocsView({
  hideSidebar = false,
  hideTabBar = false,
}: {
  hideSidebar?: boolean;
  /** Global workbench owns the Docs|Apps|… strip. */
  hideTabBar?: boolean;
} = {}) {
  const { t } = useTranslation();
  const healthy = useDocHealthStore((s) => s.healthy);
  const checking = useDocHealthStore((s) => s.checking);
  const check = useDocHealthStore((s) => s.check);
  const loadDir = useDocTreeStore((s) => s.loadDir);
  const refreshVisible = useDocTreeStore((s) => s.refreshVisible);
  const loadPending = useDocRequestStore((s) => s.loadPending);

  useEffect(() => {
    // 探测本身归 store（`ensurePolling` 幂等），视图只负责「探到在线后刷列表」。
    useDocHealthStore.getState().ensurePolling();
    void check().then((ok) => {
      if (ok) {
        void loadDir(DOC_ROOT_DIR_ID);
        void loadPending();
      }
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (healthy !== true) return;
    const timer = setInterval(() => {
      void refreshVisible();
      void loadPending();
    }, 30_000);
    return () => clearInterval(timer);
  }, [healthy, refreshVisible, loadPending]);

  const sidebar = useDragResize({
    storageKey: "acowork-doc-list-width",
    defaultWidth: 240,
    minWidth: 160,
    maxWidth: 400,
  });

  const offline = healthy === false;
  // hideTabBar: strip always owned by GlobalWorkbench in clean-style.
  void hideTabBar;

  return (
    <div className={cn("flex h-full overflow-hidden", hideSidebar ? "min-w-0 flex-1" : "w-full")}>
      {!hideSidebar && (
        <>
          <DocTreeSidebar width={sidebar.width} />
          <SplitHandle
            onMouseDown={sidebar.onHandleMouseDown}
            ariaLabel={t("appLayout.ariaLabelResizeSidebar")}
          />
        </>
      )}

      <div className={cn(CAPSULE_PANE_CN, "flex h-full min-w-0 flex-1 flex-col bg-page-bg")}>
        {offline ? (
          <OfflinePanel
            checking={checking}
            onRetry={() => void check()}
            message={t("doc.offlineTitle")}
            hint={t("doc.offlineHint")}
          />
        ) : (
          <>
            <DocPathBar />
            <div className="relative min-h-0 min-w-0 flex-1 overflow-hidden">
              <DocEditor />
            </div>
          </>
        )}
      </div>
    </div>
  );
}

function OfflinePanel({
  checking,
  onRetry,
  message,
  hint,
}: {
  checking: boolean;
  onRetry: () => void;
  message: string;
  hint: string;
}) {
  const { t } = useTranslation();
  return (
    <div className="flex h-full flex-col items-center justify-center gap-3 p-8 text-center">
      <BookOpen className="h-10 w-10 text-text-secondary " aria-hidden />
      <div>
        <p className="text-sm font-medium text-text-secondary ">{message}</p>
        <p className="mt-1 max-w-sm text-xs leading-relaxed text-text-tertiary">{hint}</p>
      </div>
      <button
        type="button"
        onClick={onRetry}
        disabled={checking}
        className="inline-flex items-center gap-1.5 rounded-md bg-accent-strong px-3 py-1.5 text-xs font-medium text-white hover:opacity-90 disabled:opacity-60"
      >
        {checking ? (
          <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden />
        ) : (
          <RefreshCw className="h-3.5 w-3.5" aria-hidden />
        )}
        {t("common.retry")}
      </button>
    </div>
  );
}
