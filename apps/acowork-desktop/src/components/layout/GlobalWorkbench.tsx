/**
 * Global Docs + Apps workbench — one tab strip, keep-alive panes.
 *
 * Pin order: Docs | Apps | open files… | open apps…
 * Switching pins only changes focus; open iframes / doc buffers stay mounted.
 */
import { useEffect, useMemo, useState } from "react";
import { cn } from "../../lib/utils";
import { CAPSULE_PANE_CN } from "../common/capsule";
import { ConfirmDialog } from "../common/ConfirmDialog";
import { HostedAppCanvas } from "../apps/HostedAppCanvas";
import {
  GlobalWorkbenchTabBar,
  type GlobalWorkbenchFocus,
} from "./GlobalWorkbenchTabBar";
import { DocsView } from "../../views/DocsView";
import { ExtensionsView } from "../../views/ExtensionsView";
import { listApps, readCachedInstalledApps, type AppDto } from "../../lib/apps-api";
import { fetchHostedAppIconDataUrl } from "../../lib/appUiCache";
import { galleryIconMap, readCachedGalleryIndex } from "../../lib/appGallery";
import { useDocEditorStore } from "../../stores/doc/editorStore";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import { useHostedAppDocumentStore } from "../../stores/hostedAppDocumentStore";
import { useLayoutStore } from "../../stores/layoutStore";
import { useTranslation } from "../../i18n/useTranslation";

export type NavViewLite = "docs" | "extensions" | "app" | string;

export function GlobalWorkbench({ currentView }: { currentView: NavViewLite }) {
  const { t } = useTranslation();

  const hostedAppId = useLayoutStore((s) => s.hostedAppId);
  const aliveHostedAppIds = useLayoutStore((s) => s.aliveHostedAppIds);
  const hostedAppsEpoch = useLayoutStore((s) => s.hostedAppsEpoch);
  const setHostedAppId = useLayoutStore((s) => s.setHostedAppId);
  const quitHostedApp = useLayoutStore((s) => s.quitHostedApp);
  const requestNavView = useLayoutStore((s) => s.requestNavView);
  const docPanelOpen = useLayoutStore((s) => s.docPanelOpen);
  const setDocPanelOpen = useLayoutStore((s) => s.setDocPanelOpen);
  const requestQuitHostedDoc = useHostedAppDocumentStore((s) => s.requestQuit);
  const hostedDocByApp = useHostedAppDocumentStore((s) => s.byAppId);
  const selectTreeNode = useDocTreeStore((s) => s.selectNode);

  const openTabIds = useDocEditorStore((s) => s.openTabIds);
  const tabLabels = useDocEditorStore((s) => s.tabLabels);
  const tabStash = useDocEditorStore((s) => s.tabStash);
  const activeTabId = useDocEditorStore((s) => s.activeTabId);
  const liveDoc = useDocEditorStore((s) => s.doc);
  const liveDirty = useDocEditorStore((s) => s.dirty);
  const focusTab = useDocEditorStore((s) => s.focusTab);
  const focusExplorer = useDocEditorStore((s) => s.focusExplorer);
  const closeTab = useDocEditorStore((s) => s.closeTab);
  const pendingCloseTabId = useDocEditorStore((s) => s.pendingCloseTabId);
  const confirmPendingCloseTab = useDocEditorStore((s) => s.confirmPendingCloseTab);
  const cancelPendingCloseTab = useDocEditorStore((s) => s.cancelPendingCloseTab);

  const [apps, setApps] = useState<AppDto[]>(() => readCachedInstalledApps() ?? []);
  const [localIcons, setLocalIcons] = useState<Record<string, string>>({});
  const galleryIcons = useMemo(
    () => galleryIconMap(readCachedGalleryIndex()),
    [hostedAppsEpoch],
  );

  useEffect(() => {
    let cancelled = false;
    void listApps()
      .then((next) => {
        if (!cancelled) setApps(next);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [hostedAppsEpoch, aliveHostedAppIds.join("|")]);

  const openApps = useMemo(() => {
    const byId = new Map(apps.map((a) => [a.id, a]));
    return aliveHostedAppIds
      .map((id) => byId.get(id))
      .filter((a): a is AppDto => !!a);
  }, [apps, aliveHostedAppIds]);

  const openAppIdsKey = openApps.map((a) => a.id).join("|");
  useEffect(() => {
    let cancelled = false;
    void Promise.all(
      openApps.map(async (a) => {
        const url = await fetchHostedAppIconDataUrl(a.id).catch(() => null);
        return url ? ([a.id, url] as const) : null;
      }),
    ).then((pairs) => {
      if (cancelled) return;
      const next: Record<string, string> = {};
      for (const p of pairs) {
        if (p) next[p[0]] = p[1];
      }
      setLocalIcons(next);
    });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [openAppIdsKey]);

  const openFiles = useMemo(
    () =>
      openTabIds.map((id) => ({
        id,
        label:
          tabLabels[id] ??
          (liveDoc?.meta.doc_id === id ? liveDoc.meta.name : id),
        dirty:
          (activeTabId === id && liveDirty) || Boolean(tabStash[id]?.dirty),
      })),
    [openTabIds, tabLabels, tabStash, activeTabId, liveDoc, liveDirty],
  );

  const focus: GlobalWorkbenchFocus = useMemo(() => {
    if (currentView === "app" && hostedAppId) {
      return { kind: "app", id: hostedAppId };
    }
    if (currentView === "extensions") {
      return { kind: "apps" };
    }
    // docs (or docs-ish while hidden): file tab vs Docs home
    if (currentView === "docs") {
      if (activeTabId) return { kind: "file", id: activeTabId };
      return { kind: "docs" };
    }
    // Keep-alive while on chat/… — report last meaningful pin for the strip
    // when the workbench is shown again; prefer apps/app if those were alive.
    if (hostedAppId) return { kind: "app", id: hostedAppId };
    if (activeTabId) return { kind: "file", id: activeTabId };
    return { kind: "docs" };
  }, [currentView, hostedAppId, activeTabId]);

  const docsSurface =
    focus.kind === "docs" || focus.kind === "file";
  const appsHomeSurface = focus.kind === "apps";
  const appSurface = focus.kind === "app";

  // Docs pin = explorer surface only; keep focused library/folder.
  const selectDocs = () => {
    setHostedAppId(null);
    focusExplorer();
    requestNavView("docs");
  };

  const selectApps = () => {
    setHostedAppId(null);
    requestNavView("extensions");
  };

  const selectFile = (docId: string) => {
    setHostedAppId(null);
    focusTab(docId);
    requestNavView("docs");
  };

  const selectApp = (appId: string) => {
    setHostedAppId(appId);
    requestNavView("app");
  };

  const closeApp = (appId: string) => {
    if (requestQuitHostedDoc(appId) === "ok") {
      quitHostedApp(appId);
    }
  };

  // Craft-open doc → keep tree selection on that file so Doc Settings /
  // permissions still resolve while the app canvas is focused.
  useEffect(() => {
    if (focus.kind !== "app") return;
    const handoff = hostedDocByApp[focus.id];
    const docId = handoff?.binding?.docId;
    if (!docId) return;
    const sel = useDocTreeStore.getState().selectedNode;
    if (sel?.kind === "doc" && sel.id === docId) return;
    selectTreeNode({
      kind: "doc",
      id: docId,
      name: handoff?.name || handoff?.binding?.fileName || docId,
    });
  }, [focus, hostedDocByApp, selectTreeNode]);

  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden bg-chat-body">
      <GlobalWorkbenchTabBar
        focus={focus}
        openFiles={openFiles}
        openApps={openApps}
        galleryIcons={galleryIcons}
        localIcons={localIcons}
        // Docs Settings only — Apps home / hosted apps have no right panel.
        panelOpen={docsSurface ? docPanelOpen : false}
        onTogglePanel={
          docsSurface ? () => setDocPanelOpen((open) => !open) : undefined
        }
        onSelectDocs={selectDocs}
        onSelectApps={selectApps}
        onSelectFile={selectFile}
        onSelectApp={selectApp}
        onCloseFile={closeTab}
        onCloseApp={closeApp}
      />

      <div className="relative min-h-0 min-w-0 flex-1 overflow-hidden">
        {/* Docs home + open-file editor (store-driven). */}
        <div
          className={cn(
            "absolute inset-0",
            docsSurface ? "z-[1]" : "invisible pointer-events-none z-0",
          )}
          aria-hidden={!docsSurface}
        >
          <DocsView hideSidebar hideTabBar />
        </div>

        {/* Apps gallery / installed shelves. */}
        <div
          className={cn(
            "absolute inset-0",
            appsHomeSurface ? "z-[1]" : "invisible pointer-events-none z-0",
          )}
          aria-hidden={!appsHomeSurface}
        >
          <ExtensionsView hideSidebar />
        </div>

        {/* Hosted craft apps — keep-alive pool. */}
        {openApps.map((app) => {
          const focused = appSurface && hostedAppId === app.id;
          return (
            <div
              key={app.id}
              className={cn(
                CAPSULE_PANE_CN,
                "absolute inset-0 overflow-hidden",
                focused ? "z-[1]" : "invisible pointer-events-none z-0",
              )}
              aria-hidden={!focused}
            >
              <HostedAppCanvas app={app} />
            </div>
          );
        })}

        {appSurface &&
          hostedAppId &&
          !openApps.some((a) => a.id === hostedAppId) && (
            <div className="flex h-full items-center justify-center text-xs text-text-tertiary">
              {`Opening ${hostedAppId}…`}
            </div>
          )}
      </div>

      <ConfirmDialog
        open={pendingCloseTabId !== null}
        title={t("doc.discardTitle")}
        message={t("doc.discardCloseTabMsg")}
        confirmLabel={t("doc.discard")}
        destructive
        onCancel={cancelPendingCloseTab}
        onConfirm={confirmPendingCloseTab}
      />
    </div>
  );
}
