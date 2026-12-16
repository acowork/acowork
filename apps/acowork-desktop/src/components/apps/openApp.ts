/**
 * Open an installed app the way the shell wants it opened.
 *
 * The two built-ins (pm / doc) have no canvas of their own to show: their
 * content lives in the left rail's 项目 / 文档 sections. Opening them as a
 * hosted webview shows the raw app shell instead (a JSON debug page for pm,
 * an empty "选择左侧文档" panel for doc) — which is what every "Open app"
 * surface used to do. They route to their native view, in its home state,
 * exactly like clicking the left rail does.
 *
 * Every surface that opens an app goes through here, so the gallery, the
 * command palette and the app detail page cannot disagree about it.
 */
import type { AppDto } from "../../lib/apps-api";
import { goDocHomeInDocsView } from "../../lib/docOpen";
import { openHostedAppGuarded } from "../../lib/ensureAppUi";
import { useLayoutStore } from "../../stores/layoutStore";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";

/** 项目 home — the projects grid, no project selected (left rail behaviour). */
export function openProjectsHome(): void {
    usePmWorkflowStore.getState().setActivePane("projects");
    usePmProjectStore.getState().selectProject(null);
    useLayoutStore.getState().requestNavView("projects");
}

/** 文档 home — the all-libraries grid, no library focused. */
export function openDocsHome(): void {
    goDocHomeInDocsView();
    useLayoutStore.getState().requestNavView("docs");
}

export async function openApp(app: AppDto): Promise<void> {
    if (app.id === "pm") {
        openProjectsHome();
        return;
    }
    if (app.id === "doc") {
        openDocsHome();
        return;
    }
    await openHostedAppGuarded(app);
}