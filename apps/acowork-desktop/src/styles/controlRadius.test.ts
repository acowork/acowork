/**
 * The control-radius knob must round every control by default and exclude
 * only the surfaces that cannot be capsules — one centralized rule.
 *
 * Why this file exists:
 *   Settings → Appearance → control radius toggles between small radii
 *   (Rounded) and the chat composer's capsule (radius = half the control
 *   height). Two wrong polarities were tried and both regressed:
 *     - a blanket `button` rule with NO exclusions pill-ified list rows,
 *       sidebar entity rows, menu options and extension cards — multi-line
 *       selection bars came back as leaf shapes;
 *     - an allowlist (fields + tones + a marker worn by every control)
 *       silently squared off every control that forgot its marker — the
 *       user's buttons, inputs and dropdowns went rectangular.
 *   The contract is therefore blanket + exclusion: the rule hits every
 *   interactive element, and the ROW vocabulary itself carries the
 *   `list-row` exclusion marker (LIST_ROW_CLASS in lib/ui-styles.ts,
 *   baked into the listRow* fills, sidebarRowCn and dropdown items), with
 *   role="option"/menuitem/treeitem as a structural safety net.
 *
 * What this pins:
 *   1. globals.css: `--radius-pill` token; exactly one `radius-pill`
 *      rule; it includes input/textarea/select/button and the
 *      `.control-surface` marker (segmented frames), and excludes the
 *      row marker + option roles + native widget types + Monaco.
 *   2. The exclusion marker rides the row vocabulary and is absent from
 *      the control vocabulary — especially the open dropdown trigger,
 *      which shares the selected-row tint but must stay a capsule.
 *   3. The shared radius tokens are not overridden on :root (dialogs /
 *      cards / menus would all inherit a capsule).
 *   4. settingsStore owns the class toggle and persists the setting.
 *
 * Why source scanning: jsdom resolves no cascade and computes no
 * geometry, so the declaration text IS the spec — same approach as
 * globalFontSize.test.ts.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { describe, expect, it } from "vitest";

const __dirname = dirname(fileURLToPath(import.meta.url));
const read = (...rel: string[]) =>
  readFileSync(resolve(__dirname, "..", ...rel), "utf8");
const css = read("styles", "globals.css");
const store = read("stores", "settingsStore.ts");
const uiStyles = read("lib", "ui-styles.ts");
const dropdownTheme = read("components", "common", "dropdownTheme.ts");

const rule = () => {
  const block = css.match(/:root\.radius-pill\s+([\s\S]*?)\{([^}]*)\}/);
  expect(block, "no radius-pill rule").not.toBeNull();
  return block!;
};

describe("control radius pill mode", () => {
  it("declares --radius-pill as the capsule token", () => {
    const m = css.match(/--radius-pill:\s*([^;]+);/);
    expect(m, "--radius-pill is not declared").not.toBeNull();
    expect(m![1].trim()).toBe("9999px");
  });

  it("has exactly nine radius-pill rules: pill, image guard, dialog, multi-line, pane, rows, loose rows, divided rows, frame child", () => {
    const rules = css.match(/:root\.radius-pill/g) ?? [];
    // One rule sets the pill radius; one guard keeps image tiles square;
    // one steps the dialog frame up a rung; one does the same for the tall
    // multi-line text frames; one gives the app's top-level panes another
    // step on top of that; one lifts dense row fills to 8px; one lifts the
    // roomy entity rows to the frame corner; one squares the rows of a
    // divided list back off; one makes a stepped-up frame's last child
    // inherit its bottom corners. A tenth means the vocabulary forked.
    expect(rules.length, "pill + image guard + dialog + multi-line + pane + rows + loose rows + divided rows + frame child").toBe(9);
    // A row inside a divided list keeps square edges: the outer frame owns
    // the corner, the hairline between rows stays straight.
    const divided = css.match(
      /:root\.radius-pill\s+\.divide-y\s+>\s+:is\([^)]*\)\s*\{([^}]*)\}/,
    );
    expect(divided, "no pill-mode divided-row rule").not.toBeNull();
    expect(divided![1]).toContain("border-radius: 0");
    // Rows stop at --radius-lg: a 24px tree row cannot wear a 12px corner.
    const rows = css.match(
      /:root\.radius-pill\s+:is\(\.list-row, \[role="option"\][^)]*\)\s*\{([^}]*)\}/,
    );
    expect(rows, "no pill-mode row rule").not.toBeNull();
    expect(rows![1]).toContain("var(--radius-lg)");
    expect(rows![1]).not.toContain("--radius-pill");
    // …while the entity rows (40px avatar ⇒ ~56px tall) take the frame step.
    const loose = css.match(/:root\.radius-pill \.list-row-loose\s*\{([^}]*)\}/);
    expect(loose, "no pill-mode loose-row rule").not.toBeNull();
    expect(loose![1]).toContain("var(--radius-xl)");
    expect(uiStyles).toMatch(/export const sidebarRowCn =\s*\n?\s*"list-row list-row-loose /);
    // The dialog frame keeps a token radius, never the capsule: a
    // stadium-shaped panel is not a dialog. Clean-style sheets use
    // `--radius-dialog` (18px); `--radius-xl` stays for dense cards.
    const dialog = css.match(
      /:root\.radius-pill\s+:is\(\[role="dialog"\], \[role="alertdialog"\], \.dialog-radius\)\s*\{([^}]*)\}/,
    );
    expect(dialog, "no pill-mode dialog frame rule").not.toBeNull();
    expect(dialog![1]).toContain("var(--radius-dialog)");
    expect(dialog![1]).not.toContain("--radius-pill");
    expect(css).toMatch(/--radius-dialog:\s*18px/);
    // Not keyed on the modal-surface token either: menus and popovers share
    // it, and a dialog-radius menu frame clips the capsule buttons inset
    // inside it.
    expect(dialog![0]).not.toContain(".bg-modal-surface");
    // Multi-line text frames wear the SAME radius as the dialog: a tall
    // box and a panel must not disagree about the vocabulary.
    const multiline = css.match(
      /:root\.radius-pill\s+:is\(textarea, pre\)\s*\{([^}]*)\}/,
    );
    expect(multiline, "no pill-mode multi-line frame rule").not.toBeNull();
    expect(multiline![1]).toContain("var(--radius-xl)");
    expect(multiline![1]).not.toContain("--radius-pill");
    // The frames that cannot be found by element wear the marker: the
    // read-only multi-line panel and the model picker's row list.
    expect(read("views", "pm", "TaskActivity.tsx")).toContain(
      '"dialog-radius rounded-md border border-border-outer"',
    );
    // clean-style: doc CONTENTS list is a borderless soft-faced card (title
    // outside, `cardSurface` body) — never a dialog-radius bordered shell.
    expect(read("views", "doc", "LibraryOverview.tsx")).toContain("cardSurface");
    // The clean-style alarm this pin existed for: a bordered dialog-radius
    // shell. The empty state's dashed frame is not that.
    expect(read("views", "doc", "LibraryOverview.tsx")).not.toContain("dialog-radius");
    // Doc info migrated to SettingsSection; permissions still keep a
    // dialog-radius member frame for pill-mode step-up.
    expect(read("views", "doc", "DocInfoCard.tsx")).toContain("SettingsSection");
    expect(read("views", "doc", "DocPermissionsCard.tsx")).toContain(
      '"dialog-radius rounded-md border border-border-divider"',
    );
    // Board / sidebar columns: soft rounded fill (not CAPSULE pane-radius,
    // which pill mode forces to 0).
    expect(read("views", "pm", "KanbanColumn.tsx")).toContain(
      "rounded-[14px]",
    );
    // The sign-in / setup cards share clean dialog chrome (`DIALOG_CARD_CLASS`
    // includes `.dialog-radius` so pill mode still steps the corner).
    expect(read("lib", "dialogChrome.ts")).toContain("DIALOG_CARD_CLASS");
    expect(read("lib", "dialogChrome.ts")).toMatch(/dialog-radius.*rounded-\[18px]/s);
    for (const rel of [
      ["components", "account", "LoginView.tsx"],
      ["components", "account", "SetupRequiredView.tsx"],
    ]) {
      const src = read(...rel);
      expect(src, `${rel.join("/")} must use DIALOG_CARD_CLASS`).toContain("DIALOG_CARD_CLASS");
      expect(src, `${rel.join("/")} must keep a max-w sizing`).toMatch(/max-w-(xs|sm)/);
    }
    // The one modal with no `role="dialog"` carries the marker instead.
    expect(read("components", "agent-list", "PermissionDialog.tsx")).toContain(
      '"dialog-radius relative z-10 w-full max-w-md rounded-[18px] border border-border-outer',
    );
    // clean-style: task cards + workflow nodes use soft fills, not
    // dialog-radius bordered shells.
    expect(read("views", "pm", "TaskCard.tsx")).toContain("rounded-[14px]");
    expect(read("views", "pm", "TaskCard.tsx")).toContain("bg-black/[0.04]");
    const node = read("views", "pm", "workflow", "WorkflowCanvas.tsx");
    expect(node).toContain("rounded-[14px]");
    // The node is the canvas payload — it floats on the shared card face, it
    // is no longer a wash punched into the grid.
    expect(node).toContain("bg-card-face card-lift");
    expect(node).not.toContain("rounded-[5px]");
    // A menu's footer action ("Add Model" / "Add Workspace" / compress
    // summary) KEEPS the capsule: it is a full-width button, and the pill is
    // the shape it is supposed to wear. It must not be marked as a row — and
    // no menu panel may be keyed on the modal-surface token, or its 12px
    // frame clips the capsule's rounded end.
    for (const rel of [
      ["components", "chat", "ChatPanel.tsx"],
      ["components", "chat", "ContextUsageIcon.tsx"],
      ["components", "workspace", "WorkspaceSelector.tsx"],
    ]) {
      expect(read(...rel), `${rel.join("/")} footer action must stay a capsule`).not.toContain(
        "list-row mx-3",
      );
    }
    expect(read("components", "harness", "ModelMultiSelect.tsx")).toContain(
      '"dialog-radius mt-1 overflow-hidden rounded border border-border-outer"',
    );
    // The per-model capability card inside that list is the same frame.
    expect(read("components", "harness", "ModelCapEditor.tsx")).toContain(
      '"dialog-radius rounded border border-border-outer"',
    );
    // …as is the collapsible JSON-import box in the Add Custom Provider
    // flow.
    expect(read("components", "harness", "AddProviderFlow.tsx")).toContain(
      '"dialog-radius rounded-md border border-border-divider"',
    );
    // Floating panels too: the title bar's Gateway / Appearance popovers
    // share one surface token, so one marker covers both.
    expect(read("components", "layout", "titleBarMenu.ts")).toContain(
      '"dialog-radius absolute right-0 z-40 mt-1 w-80 rounded-lg',
    );
    // clean-style: top-level panes stay square even in pill mode — only
    // controls / dialogs round up. The marker still rides CAPSULE_PANE_CN.
    const pane = css.match(/:root\.radius-pill \.pane-radius\s*\{([^}]*)\}/);
    expect(pane, "no pill-mode pane rule").not.toBeNull();
    expect(pane![1]).toContain("border-radius: 0");
    expect(read("components", "common", "capsule.ts")).toMatch(
      /"pane-radius flex min-h-0 flex-col overflow-hidden rounded-none/,
    );
    // Settings / right-panel cards are the same frame family: the one
    // `ListBox` box variant is what both of them mount.
    expect(read("components", "common", "list", "ListBox.tsx")).toContain(
      '"dialog-radius overflow-hidden rounded-md border border-border-outer bg-panel-block"',
    );
    // …and a stepped-up frame's last child must not cut its corner short.
    // A BUTTON is excluded: a capsule action that ends the frame (the
    // context-usage popover's compress button) would lose its bottom
    // corners to the frame radius.
    const child = css.match(
      /:root\.radius-pill\s+:is\([^)]*\.dialog-radius[^)]*\)\s*>\s*:last-child(?::not\([^)]*\))*\s*\{([^}]*)\}/,
    );
    expect(child, "no frame-child corner rule").not.toBeNull();
    expect(child![1]).toContain("border-bottom-left-radius: inherit");
    expect(child![0]).toContain(":not(button)");
    // A dialog content column beside the nav must stay square at the seam,
    // or it inherits the sheet's bottom-left corner and arcs into the nav.
    expect(child![0]).toContain(":not(.dialog-content-pane)");
    expect(
      read("components", "settings", "SettingsPage.tsx"),
      "settings dialog content column must opt out",
    ).toContain("dialog-content-pane");
    expect(
      read("components", "right-panel", "AgentPanelsDialog.tsx"),
      "bot-setup dialog content column must opt out",
    ).toContain("dialog-content-pane");
  });

  it("rounds every interactive element by default", () => {
    const sel = rule()[1];
    for (const el of ["input", "select", "button"]) {
      expect(sel, `:is() must include ${el}`).toMatch(
        new RegExp(`:is\\([^)]*\\b${el}\\b`),
      );
    }
    // Multi-line fields are excluded: a half-height radius on a tall
    // textarea is a stadium shape (the Edit-task Description, Remark).
    expect(sel, ":is() must NOT include textarea").not.toMatch(
      /:is\([^)]*\btextarea\b/,
    );
    // Non-interactive chrome that must stay concentric with its pill
    // children (segmented frames) opts in with the marker.
    expect(sel).toContain(".control-surface");
    // Surfaces that follow the setting without being controls (the
    // sidebar group bands) opt in with their own marker.
    expect(sel).toContain(".radius-follow");
  });

  it("excludes the row vocabulary and native widget geometry", () => {
    const sel = rule()[1];
    const notBlock = sel.slice(sel.indexOf(":not("));
    for (const ex of [
      "textarea",
      ".list-row",
      ".fixed-radius",
      ".flat-surface",
      '[role="option"]',
      '[role="menuitem"]',
      '[role="menuitemradio"]',
      '[role="treeitem"]',
      '[type="checkbox"]',
      '[type="radio"]',
      ".monaco-editor",
    ]) {
      expect(notBlock, `:not() must exclude ${ex}`).toContain(ex);
    }
  });

  it("keeps the menu panels flat instead of capsule rows", () => {
    // A menu is a stack of hairline dividers with FULL-BLEED rows: the
    // frame's 6px corner IS the panel's corner, so a capsule row has
    // nowhere to stand — the account menu's hovered "Settings" row read as
    // a pill inside a rounded-square menu, and the git history picker's
    // search field followed it. Wearing the marker on the three panel
    // roots reaches every row, field and pager button inside them.
    for (const file of [
      ["components", "common", "ContextMenu", "ContextMenu.tsx"],
      ["components", "editor", "CommitPicker.tsx"],
      ["views", "pm", "pmPopover.tsx"],
    ]) {
      expect(read(...file), file.join("/")).toContain("flat-surface");
    }
  });

  it("bakes the exclusion marker into the row vocabulary", () => {
    // The fills every row composes — the marker rides them, so marking
    // the ~30 row surfaces happens in one file.
    for (const name of [
      "listRowHover",
      "listRowHoverInset",
      "listRowSelected",
      "listRowSelectedInset",
    ]) {
      expect(uiStyles, `${name} must wear the marker`).toMatch(
        new RegExp(`export const ${name} =[\\s\\S]{0,220}?\\$\\{LIST_ROW_CLASS\\}`),
      );
    }
    expect(uiStyles).toMatch(/export const sidebarRowCn =\s*"list-row /);
    expect(dropdownTheme).toMatch(/DROPDOWN_ITEM_CLASS =\s*`\$\{LIST_ROW_CLASS\}/);
    // Rows that hand-copy the geometry instead of composing a fill must
    // wear the marker on their BASE class. They used to get it only from
    // the hover branch, so the SELECTED branch — the solid accent wash,
    // which is not a row fill — pill-ified: the settings list's active
    // section came back as a capsule while every other list stayed square.
    expect(read("components", "common", "SectionPane.tsx")).toMatch(
      /"list-row relative flex .*rounded-md/,
    );
    // AgentList composes the shared entity-row token (`sidebarRowCn`),
    // which already wears `list-row` — do not require a hand-copied base.
    expect(read("components", "agent-list", "AgentList.tsx")).toContain("sidebarRowCn");
    expect(uiStyles).toMatch(/export const sidebarRowCn =\s*"list-row /);
  });

  it("keeps the marker out of the control vocabulary", () => {
    // The open dropdown trigger shares the selected-row wash; wearing
    // the marker would square it while closed it is a capsule.
    expect(uiStyles).toMatch(
      /export const listRowSelectedTint =\s*\n?\s*"bg-\[var\(--color-accent\)\]\/15/,
    );
    const trigger = dropdownTheme.match(/DROPDOWN_TRIGGER_ACTIVE_CLASS = cn\(([^)]*)\)/)![1];
    expect(trigger).toContain("listRowSelectedTint");
    expect(trigger).not.toContain("listRowSelected,");
    // Buttons/fields must never wear the row exclusion.
    for (const token of ["toolbarButton", "dialogButton", "cardButton"]) {
      const decl = uiStyles.match(new RegExp(`export const ${token}\\w* =[^;]+;`, "g")) ?? [];
      for (const d of decl) expect(d).not.toContain("LIST_ROW_CLASS");
    }
  });

  it("steps the popover menu family up with the dialog frames", () => {
    // In capsule mode a popover frame must carry the dialog corner
    // (`dialog-radius` → --radius-dialog), or it reads as a square box
    // next to the usage popover that shares its toolbar.
    const chatPanel = read("components", "chat", "ChatPanel.tsx");
    // Model menu — ONE frame now (the reasoning depth is a view of the same
    // box, not a second menu), portalled + `fixed` so an `overflow-hidden`
    // pane cannot crop it. The account fly-out keeps its own fixed frame.
    expect(chatPanel).toContain(
      '"dialog-radius z-[100] overflow-hidden rounded-md border shadow-lg",',
    );
    expect(chatPanel).toMatch(
      /className="dialog-radius fixed z-50 overflow-hidden rounded-md border shadow-lg/,
    );
    // 会话历史 dropdown + the right-panel session dropdown.
    expect(read("components", "chat", "SessionTabBar.tsx")).toContain(
      'className="dialog-radius absolute right-0 top-full mt-1 w-72 rounded-md border',
    );
    expect(read("components", "chat", "SessionPanel.tsx")).toContain(
      '<div className="dialog-radius absolute bottom-full left-0 mb-2 w-72 rounded-md border',
    );
    // Workspace selector — the frame the other menus are measured against.
    expect(read("components", "workspace", "WorkspaceSelector.tsx")).toContain(
      '"dialog-radius w-80 max-w-[calc(100vw-2rem)] overflow-hidden rounded-xl border',
    );
    // The right-click menu family (the session tab's context menu and the
    // pm popovers share the `.context-menu` frame) steps up with them —
    // a 6px menu next to the 18px session-history dropdown read as a
    // different widget.
    expect(read("components", "common", "ContextMenu", "ContextMenu.tsx")).toContain(
      "context-menu dialog-radius flat-surface",
    );
    expect(read("views", "pm", "pmPopover.tsx")).toContain(
      "context-menu dialog-radius flat-surface",
    );
  });

  it("does not round the shared radius tokens on :root", () => {
    // The leaf-shape regression on surfaces: overriding --radius-md
    // globally would pill-ify dialogs, cards and menus.
    const rootBlock = css.match(/:root \{([\s\S]*?)\n\}/);
    expect(rootBlock, "no :root block").not.toBeNull();
    expect(rootBlock![1]).not.toMatch(/--radius(-sm|-md)?:\s*9999px/);
  });

  it("keeps image tiles and file banners at their own shape", () => {
    // A thumbnail is a tile and a deliverable banner is a rectangle — the
    // pill rule must not turn them into a circle / a stadium.
    const notBlock = rule()[1].slice(rule()[1].indexOf(":not("));
    expect(notBlock).toContain(".fixed-radius");
    // Belt and braces: an unmarked button wrapping an <img> keeps the
    // content's shape too.
    const hasImg = css.match(/:root\.radius-pill[\s\S]*?:has\([\s\S]*?\)\s*\{[^}]*\}/);
    expect(hasImg, "the :has(> img) guard is missing").not.toBeNull();
    expect(hasImg![0]).toContain("> img");
    // The marker is on the surfaces that own their shape.
    for (const rel of [
      ["components", "chat", "ChatDeliverablesRow.tsx"],
      ["components", "chat", "ChatAttachmentChip.tsx"],
      ["components", "chat", "AttachmentChipRow.tsx"],
    ]) {
      expect(read(...rel), `${rel.join("/")} must keep its own shape`).toContain(
        "fixed-radius",
      );
    }
    // A section header is not a control: the todo banner and the card
    // title bar keep their square seam with the body below.
    expect(read("lib", "ui-styles.ts")).toMatch(
      /chatCardTitleBarBase = \(border: string\) =>\s*\n?\s*`fixed-radius /,
    );
    const chatPanel = read("components", "chat", "ChatPanel.tsx");
    expect(chatPanel).toContain(
      '"fixed-radius flex items-center w-full px-2.5 py-1.5',
    );
    // The todo list and the pending queue are divided lists: their rows wear
    // the row marker (`listRowHover`), and pill mode only squares a row back
    // off inside a `divide-y` container. One `border-b` per row instead lets
    // the 8px row corner curl the hairline into a stack of little cards.
    expect(
      chatPanel.match(/max-h-32 overflow-y-auto divide-y divide-border-divider/g),
      "both row stacks must be divide-y containers",
    ).toHaveLength(2);
    expect(chatPanel).not.toContain("border-b border-border-divider last:border-b-0");
    // The title bar's 32px glyph buttons are window chrome, not controls:
    // a circle next to the OS window buttons reads as a bug.
    const titleBar = read("components", "layout", "TitleBar.tsx");
    for (const m of titleBar.match(/className="[^"]*h-8 w-8[^"]*"/g) ?? []) {
      expect(m, "every title-bar glyph button keeps its own square shape").toContain(
        "fixed-radius",
      );
    }
    expect(read("components", "layout", "titleBarMenu.ts")).toMatch(
      /"fixed-radius flex h-8 w-8 items-center justify-center rounded transition-colors"/,
    );
    // The nav rails' 40×40 icon tiles (left + right) are rail slots, not
    // capsules: one shared marker in NavButton covers both rails.
    expect(read("components", "common", "NavButton.tsx")).toMatch(
      /"fixed-radius group relative flex h-10 w-10/,
    );
  });

  it("is applied and persisted by the settings store", () => {
    expect(store).toContain('classList.toggle("radius-pill"');
    expect(store).toContain('STORAGE_KEY_CONTROL_RADIUS = "acowork-control-radius"');
    // Boot and account-switch rehydrate must both call the applier.
    expect(store.match(/applyControlRadius\(/g)!.length).toBeGreaterThanOrEqual(3);
  });
});
