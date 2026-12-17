/**
 * Regression guard for the update dots and where an upgrade is offered.
 *
 * Source-scanned like `attentionDot.test.ts`, and for the same reason: what
 * has to survive a refactor is WIRING, not pixels. Three ways this silently
 * stops working, each of which must fail a test:
 *
 * 1. A surface starts fetching `/api/updates` on its own. Two fetches disagree
 *    the moment one of them is stale, and a dot that contradicts the panel it
 *    points at is worse than no dot.
 * 2. The dot is drawn outside the permission gate. The node gear only exists
 *    for a caller who may manage that node; a dot on anything else tells a
 *    user about a machine they cannot change.
 * 3. The upgrade button lands on a row nobody can act on (a settings list row)
 *    instead of the node's own settings dialog, whose manage permission is
 *    what authorizes the route.
 */
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, resolve } from "node:path";
import { describe, expect, it } from "vitest";

const read = (p: string) => readFileSync(resolve(process.cwd(), p), "utf8");

const agentList = read("src/components/agent-list/AgentList.tsx");
const settingsPage = read("src/components/settings/SettingsPage.tsx");
const permissionDialog = read("src/components/agent-list/PermissionDialog.tsx");
const store = read("src/stores/updatesStore.ts");

function tsFiles(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const full = join(dir, name);
    if (statSync(full).isDirectory()) return tsFiles(full);
    return /\.tsx?$/.test(name) ? [full] : [];
  });
}

describe("update status has one source", () => {
  it("only the store reads GET /api/updates", () => {
    const root = resolve(process.cwd(), "src");
    const callers = tsFiles(root)
      .filter((f) => !/\.test\.tsx?$/.test(f))
      .filter((f) => readFileSync(f, "utf8").includes("fetchUpdates("))
      .map((f) => f.slice(root.length + 1).replace(/\\/g, "/"))
      .sort();
    // The API module defines it, the store is its one caller.
    expect(callers).toEqual(["lib/updatesApi.ts", "stores/updatesStore.ts"]);
  });
});

describe("the two sidebar dots", () => {
  it("the settings gear wears the dot when anything can be upgraded", () => {
    expect(agentList).toContain('data-testid="settings-update-dot"');
    expect(agentList).toMatch(/anyUpdateAvailable\(s\.snapshot, s\.shellUpdate\)/);
  });

  it("a node's gear wears the dot only where the gear itself renders", () => {
    const header = agentList.slice(agentList.indexOf("function NodeGroupHeader"));
    const gear = header.slice(header.indexOf("{canManage && ("));
    // The dot sits inside the `canManage &&` button — the gear's own gate.
    expect(gear).toContain('data-testid="node-update-dot"');
    // And the flag comes from the Gateway's verdict, not a local comparison.
    expect(agentList).toContain("updateAvailable={outdatedNodes.has(group.nodeId)}");
    expect(agentList).toMatch(/outdatedNodeIds\(updateSnapshot\)/);
  });
});

describe("the settings nav", () => {
  it("puts the dot on the General row, where About answers it", () => {
    const general = settingsPage.slice(settingsPage.indexOf('id: "general",'));
    const row = general.slice(0, general.indexOf("},"));
    expect(row).toContain("badge: updatePending ? <NavDot /> : undefined");
    expect(settingsPage).toMatch(/anyUpdateAvailable\(s\.snapshot, s\.shellUpdate\)/);
  });

  it("keeps the upgrade controls in About, not in Connection diagnostics", () => {
    const about = settingsPage.slice(settingsPage.indexOf('title={t("settings.about")}'));
    expect(about).toContain("<UpdateApplyButton />");
    const diagnostics = settingsPage.slice(
      settingsPage.indexOf('title={t("settings.connectionDiagnostics")}'),
      settingsPage.indexOf('title={t("settings.about")}'),
    );
    expect(diagnostics).not.toContain("UpdateApplyButton");
    // Neither upgrade button (gateway's nor the shell's) lives down there.
    expect(diagnostics).not.toContain("settings.updateNow");
  });
});

describe("the node's own settings dialog", () => {
  it("offers the upgrade behind the node manage gate", () => {
    expect(permissionDialog).toContain("data-node-update");
    expect(permissionDialog).toContain(
      '{target.kind === "node" && target.canManage !== false && (',
    );
    // The version row is unconditional behind that gate; the badge and the
    // button are the only part the verdict controls.
    expect(permissionDialog).toContain("{nodeInfo?.version ?? \"—\"}");
    expect(permissionDialog).toContain("<UpdateApplyButton nodeId={target.id} />");
  });

  it("never offers an upgrade the sidebar row could not carry", () => {
    // The Gateway tab's node list is a table of what is running, not a place
    // to replace binaries — that lives in the node's settings dialog.
    expect(settingsPage).not.toContain("<UpdateApplyButton nodeId={id} />");
  });
});

describe("an apply in flight outlives the dialog", () => {
  const controls = read("src/components/common/UpdateControls.tsx");

  it("keeps the apply phase in the store, not in the button", () => {
    // A local useState dies with the dialog: reopen it mid-upgrade and the
    // row would offer "Update now" again while the tarball is being unpacked.
    expect(controls).not.toContain("useState");
    expect(controls).toContain('s.applies[nodeId ?? "gateway"]');
    expect(store).toContain("applyUpdate");
    expect(settingsPage).toContain("s.applies.desktop");
  });
});

describe("local mode upgrades through the Desktop alone", () => {
  it("offers no core self-update while the Desktop owns the local Gateway", () => {
    // The Desktop installer ships the same nine sidecars, so a local core
    // button can only split one install into two versions.
    expect(settingsPage).toContain("{!ownsLocalStack && gatewayUpdateAvailable(updates) && (");
    expect(permissionDialog).toContain("!ownsLocalStack &&");
    expect(agentList).toContain('s.localOwnership === "owned"');
  });

  it("installs the shell over the old one instead of asking to uninstall", () => {
    // `passive` still shows Tauri's NSIS reinstall page (uninstall / do not
    // uninstall); `quiet` (/S) skips every page and overwrites in place.
    const conf = JSON.parse(read("src-tauri/tauri.conf.json"));
    expect(conf.plugins.updater.windows.installMode).toBe("quiet");
  });
});

describe("the store", () => {
  it("reuses a snapshot instead of re-asking on every mount", () => {
    expect(store).toContain("REFRESH_MS");
    expect(store).toMatch(/Date\.now\(\) - get\(\)\.fetchedAt < \(get\(\)\.snapshot\?\.target/);
  });
});
