/**
 * Global UI style constants for consistent component appearance.
 * All input fields, buttons, and interactive elements should use these tokens.
 */

// ── Hover highlight ─────────────────────────────────────────────────

/**
 * The ONE hover background for every clickable surface: text buttons,
 * icon buttons, toolbar triggers, dialog actions and list rows alike.
 *
 * It is the same accent wash the menu/list rows wear (`listRowHover` is an
 * alias below), so the cursor reads identically whether it crosses a menu
 * item or a button. A neutral zinc/grey hover used to be the button default;
 * that made the toolbar look like a different widget from the menu it opens.
 *
 * Kept first in the file because the button tokens below compose it at
 * module-evaluation time — a copy of the recipe declared later would hit
 * the temporal dead zone.
 */
export const interactiveHover =
  "hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15";

/**
 * Marker class worn by the centralized CONTROL chrome — the field surface
 * (StyledInput / dropdown / DateTimePicker triggers), the toolbar, dialog
 * and card button tokens, and the segmented-choice frames with their
 * option buttons. It carries no styling of its own.
 *
 * It exists for the pill radius mode (`styles/globals.css`
 * `:root.radius-pill`): that mode follows this vocabulary, not raw
 * elements, because list rows and cards are `<button>`s too and must
 * keep rectangular selection bars. Anything that should round with the
 * mode wears this marker; anything list-shaped must not.
 */
export const CONTROL_SURFACE_CLASS = "control-surface";

/**
 * Marker class worn by a surface that FOLLOWS the radius setting but is
 * not an interactive control — the sidebar group bands (node / groups /
 * users). They are plain `<div>`s, so the pill rule (which matches
 * interactive elements) skips them; the band is a labelled surface, and
 * the user asked for it to be a capsule in pill mode.
 *
 * Distinct from CONTROL_SURFACE_CLASS: that marker means "round with the
 * mode AND keep concentric with pill children"; this one only carries the
 * radius. Both are opted IN — the pill rule's polarity is
 * round-by-default, exclude-the-exceptions.
 */
export const RADIUS_FOLLOW_CLASS = "radius-follow";

/**
 * Marker class worn by a surface that KEEPS ITS OWN SHAPE in every radius
 * mode — image thumbnails and the turn's deliverable file banners. Their
 * geometry is the content's, not a control's: a 56×56 preview is a square
 * tile, and a file banner is a rectangle with a name in it. Pill-ifying
 * them turns a thumbnail into a circle and a file banner into a stadium.
 * Same for the title bar's 32px glyph buttons (window chrome, the Gateway /
 * Appearance triggers) and the nav rails' 40×40 icon tiles (NavButton): a
 * circle among OS window controls or rail slots reads as a bug.
 *
 * Distinct from CONTROL_SURFACE_CLASS (round with the mode) and
 * RADIUS_FOLLOW_CLASS (round with the mode, non-interactive): this one
 * says "my shape is my own".
 */
export const FIXED_RADIUS_CLASS = "fixed-radius";

/**
 * Marker class worn by the LIST-ROW chrome — the selection/hover bar of a
 * list item, menu option, tree row, sidebar entity row or card row. It
 * carries no styling of its own; it exists so the pill radius mode
 * (`styles/globals.css` `:root.radius-pill`) can EXCLUDE rows while
 * rounding every other control. Multi-line rows cannot be capsules: a
 * half-height radius on a tall bar clamps to a leaf shape.
 *
 * The marker rides the row fills (`listRow*`) and the row geometries
 * (`sidebarRowCn`, dropdown items) so all ~30 row surfaces are excluded
 * from one place. A control that merely shares a tint
 * (`DROPDOWN_TRIGGER_ACTIVE_CLASS`) uses the split-out `*Tint` token
 * instead, so an open trigger keeps the control radius.
 */
export const LIST_ROW_CLASS = "list-row";

// ── doc view top path row ───────────────────────────────────────────

/**
 * The one path row shared by all three doc-view states: library landing,
 * library overview and an open document.
 *
 * It is deliberately a single token: the row used to be sized per state
 * (`min-h: --ui-list-header-h` on the two landing states, `py-1` on the open
 * document), so walking from the landing into a library made the banner
 * change height under the cursor. `py-1` + a 16px breadcrumb fixes the row at
 * 24px; anything put inside it must stay within that band — see
 * `docTopBarAction`.
 */
export const docTopBarRow =
  "flex shrink-0 items-center justify-between gap-2 border-b border-black/[0.04] px-3 py-1 dark:border-white/[0.06]";

/**
 * A compact action living in `docTopBarRow` (review entry, new library).
 *
 * `px-1.5 py-0.5 text-11` keeps it at 18px tall, i.e. inside the 24px row.
 * A `text-xs py-1` button (24px + padding) is what made the landing banner
 * 8px taller than every other state.
 */
export const docTopBarAction =
  "inline-flex shrink-0 items-center gap-1 rounded-md px-1.5 py-0.5 text-11 transition-colors";

// ── Input field styles ──────────────────────────────────────────────

/** Standard input field (text, number, etc.) */
export const inputBase =
  "w-full rounded border border-input-border bg-input-bg px-3 py-[var(--ui-input-py)] text-xs outline-none transition-colors focus:border-[var(--color-accent)] ";

/** Read-only input field */
export const inputReadonly =
  "rounded border border-border-outer bg-surface-subtle px-3 py-[var(--ui-input-py)] text-xs ";

// Note: dropdown styling was historically provided via `selectBase` and
// `selectArrowStyle` here. It now lives in
// `components/common/dropdownTheme.ts`, consumed by `Dropdown.tsx` and by
// every popup-menu surface. All call sites have been migrated; do not
// reintroduce these tokens or a second dropdown surface palette.

/** Font-mono input (for API keys, codes) */
export const inputMono =
  "rounded border border-border-outer px-3 py-[var(--ui-input-py)] font-mono text-xs dark:bg-zinc-900 ";

// ── Button styles ───────────────────────────────────────────────────

/**
 * Toolbar button (borderless, compact) — used for Model/Workspace selectors.
 *
 * The `disabled:` variants are load-bearing, not decoration: ADR-076 read-only
 * sessions gate the whole session-write toolbar on the `disabled` attribute, and
 * a bare `disabled` with no visual difference is indistinguishable from an
 * enabled button — users click and nothing happens. `hover:bg-transparent` is
 * the key part: without it a disabled button still lights up on hover while
 * refusing the click, which reads as a broken control.
 *
 * Hover background is `interactiveHover`, i.e. the same accent tint the
 * dropdown rows wear — no neutral grey button chrome.
 */
export const toolbarButton =
  `${CONTROL_SURFACE_CLASS} inline-flex items-center gap-1 rounded px-2 py-1.5 text-xs transition-colors text-text-tertiary ${interactiveHover} hover:text-text-secondary disabled:cursor-not-allowed disabled:opacity-50 disabled:hover:bg-transparent dark:disabled:hover:bg-transparent`;

/**
 * Composer right-cluster icon button — visibility / context-usage /
 * attachment / send.
 *
 * Fixed 28x28 (`h-7 w-7`) + `rounded-md` so all four hover highlight
 * rectangles are identical. Do NOT reach for `toolbarButton` here: it is
 * sized for a text label (`px-2 py-1.5` breathing room around the label),
 * which renders 30px wide with a 4px radius — 2px wider and visibly
 * boxier next to these. Icon-only buttons share this token instead.
 *
 * `disabled:*` carries the same load as `toolbarButton`: a disabled send
 * button with no visual difference is indistinguishable from an enabled
 * one, and `hover:bg-transparent` keeps a disabled button from lighting
 * up while refusing the click.
 */
export const toolbarIconButton =
  `${CONTROL_SURFACE_CLASS} inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md transition-colors text-text-tertiary ${interactiveHover} hover:text-text-secondary disabled:cursor-not-allowed disabled:opacity-50 disabled:hover:bg-transparent dark:disabled:hover:bg-transparent`;

/**
 * The two mirrored circular controls at the ends of a composer's input row:
 * `+` (or the paperclip on the Chat surface) on the far left, Send on the far
 * right. Same 32px circle, different fill — the frame grey for the secondary
 * action, the solid button ink for the primary one. Two glyph buttons of
 * different size at the two ends of one row read as a misalignment, not as a
 * hierarchy, and the round pair is what keeps the row's ends symmetric while
 * the field between them grows.
 *
 * The `+` fill is `--color-chat-input-bg` on purpose: the circle then matches
 * the frame the card sits in, so the eye reads three layers (frame > card >
 * circle) instead of one flat white row.
 *
 * Send is the INVERTED-INK circle: `--color-text` for the fill and
 * `--color-bg` for the glyph. Deriving both from the pack's ink means the
 * circle flips by itself — dark fill with a light glyph in a light theme,
 * light fill with a dark glyph in a dark theme. The `btn-solid` token is not
 * usable here: it is the cross-mode primary fill and stays dark in BOTH
 * themes, which rendered the send glyph as the same dark disc twice.
 * `hover:text-bg` is required, not decorative: it overrides the
 * `hover:text-text-secondary` inherited from `toolbarIconButton`, which would
 * otherwise paint the glyph the same colour as its own hover fill.
 */
export const composerPlusButton =
  `h-[32px] w-[32px] rounded-full bg-chat-input-bg text-text-secondary hover:text-text`;
export const composerSendButton =
  `h-[32px] w-[32px] rounded-full bg-text text-bg hover:bg-text-secondary hover:text-bg`;

/**
 * Model pill on a composer's input row (right cluster, left of the usage
 * icon). Borderless on purpose: inside the capsule a bordered toolbar chip
 * reads as a second frame.
 *
 * It is a DRAWER with two states, and the owner picks one per render —
 * `composerModelPill` (a circle with only the logo) and
 * `composerModelPillDrawer` (drawn out to show the model name). The state is
 * NOT CSS `:hover`: while the model menu is open the pointer sits inside the
 * menu, `:hover` on the pill is gone, and a hover-only chrome collapsed its
 * padding and background around a name that was still (correctly) visible.
 * The pill's owner knows both halves (pointer inside, menu open) and says so
 * with the class it passes.
 *
 * Exactly ONE of the two is ever applied, so the two never fight over the
 * same property — do not merge them into a base plus an override.
 *
 * The 16rem label cap is only an upper bound: the pill must also SHRINK, so
 * the row can squeeze it back to whatever the composer actually has. Do not
 * put `shrink-0` back — on a narrow composer (a phone, a split pane) the
 * name then runs past the input box instead of ellipsizing inside it. The
 * callers' trailing cluster carries `min-w-0` for the same reason.
 *
 * There is deliberately no `min-w-8` floor here: the trigger appends
 * `min-w-0 max-w-full` after the caller's class, and `cn` is tailwind-merge,
 * so a floor in this string is silently eaten. The logo's own `shrink-0` is
 * what keeps the circle from collapsing to nothing.
 *
 * `h-8` (not `h-7`) puts the pill on the same 32px centreline as the round
 * usage and send buttons beside it.
 */
const COMPOSER_PILL_FRAME =
  "inline-flex h-8 shrink items-center gap-1 overflow-hidden rounded-full transition-[width,background-color,color] duration-200 ease-out [&>[data-toolbar-text]]:max-w-[16rem]";
export const composerModelPill =
  `${COMPOSER_PILL_FRAME} w-8 justify-center px-0 text-text-tertiary`;
export const composerModelPillDrawer =
  `${COMPOSER_PILL_FRAME} w-auto justify-start px-1.5 bg-surface-hover text-text-secondary`;

/**
 * Composer chrome — the capsule is a raised CARD, not an outlined field: no
 * border, the shared `--shadow-card` elevation step (`.card-lift`, which in
 * dark mode also carries the inset ring that draws the edge) over the
 * `chat-input-top` face. The `+` / send alignment below depends on this
 * geometry: with no border the content box starts at `mx-6` exactly, so the
 * `+` circle's centre is `24 + 5 + 16 = 45` from the pane edge.
 */
/** The bar every surface ends on — the composer shell and the sidebar's
 *  account row are read as ONE line across the window.
 *
 *  `py-[6px]`, not `py-[5px]`: the row inside is 32px (the buttons' height),
 *  so 6 + 32 + 6 = 44 exactly and the `+` circle is centred in the bar instead
 *  of sitting 1px low inside the `min-h` slack. With the account avatar centred
 *  in a bar of this height, the two centres coincide by construction — the old
 *  `pb-3.5` + `py-1` account row derived its centre from the *avatar's* size,
 *  which is why that avatar drifted up when the avatar token grew. */
export const COMPOSER_SHELL_CN =
  "min-h-[44px] rounded-[22px] bg-chat-input-top card-lift px-[5px] py-[6px]";

/** Outer composer column — same inset as the execution / chat surfaces. */
export const COMPOSER_WRAP_CN = "relative mx-6 mb-2";

// Toolbar "open / active" chrome now lives in
// `components/common/dropdownTheme.ts` (`DROPDOWN_TRIGGER_ACTIVE_CLASS`).
// A second literal copy used to sit here as `toolbarButtonActive`; it had no
// consumers and was removed so the recipe cannot drift. A grey active state
// is exactly what made an open dropdown read as a different widget from its
// own menu.

/**
 * List-row tokens.
 *
 * One tint family drives every list in the app — popups (model · account
 * · reasoning · workspace · skills), panels (`ListRow` / `ExpandableRow`
 * over `ListBox`), the todo/queued-message rows above the input, the
 * file tree, the ask-question options, the search results, etc. — so the
 * cursor passing over a row reads the same way everywhere.
 *
 * The four states step on one accent scale (`--color-accent` is the
 * preset the user picked; the percentages below keep the tint legible on
 * both light and dark surfaces without re-defining a separate dark tone):
 *
 *   listRowHover         — cursor passing over an unselected row
 *   listRowHoverInset    — same, on the darker sub-surface revealed by
 *                          an expanded card (one step stronger so it
 *                          still reads on the inset body)
 *   listRowSelected      — the current selection
 *   listRowSelectedInset — same, on the inset sub-surface
 *
 * The selected state is always at least one step louder than the
 * unselected hover, so "which row is active" is the first thing the eye
 * picks out in a long list. The tokens only set the background — the
 * LABEL keeps the unselected rows' own foreground so we don't stamp
 * accent text on top of an accent wash (that reads as "warning", not
 * as "this one"). The check mark / leading icon stays accent, and
 * carries the "selected" semantic by itself.
 *
 * `menuItemHover` / `menuItemSelected` are kept as aliases for the popup
 * menus so the call sites that imported them by their old names still
 * typecheck. New code should reach for `listRow*` directly.
 */

// Cursor over an unselected row on the raised list surface (default).
// One tint family for the whole app: every list — popups, side panels,
// file tree, search results, todo/queued rows, ask options, subtask
// tree, review queue, trash, etc. — shares the same accent /10 (light)
// / /15 (dark). The previous split between "card" and "inset" tints
// read as two different list families when the cursor crossed between
// them (AgentList vs FileTree was the canonical pair), so the cursor
// passing over a row now reads the same way everywhere. Buttons share the
// very same token (`interactiveHover`) so a toolbar trigger and the menu
// row it opens light up in one colour — the ROW token adds the `list-row`
// marker on top of that shared tint, so the pill radius mode can round
// the trigger while the row it opens stays rectangular (see LIST_ROW_CLASS).
export const listRowHover = `${LIST_ROW_CLASS} ${interactiveHover}`;

// Cursor over an unselected row on the inset sub-surface (one step deeper).
// Reserved for the body revealed by an ExpandableRow header (PROMPT /
// context-snapshot / compression-history / tool lists), which sits one
// surface darker than the rest of the app.
export const listRowHoverInset =
  `${LIST_ROW_CLASS} hover:bg-[var(--color-accent)]/15 dark:hover:bg-[var(--color-accent)]/20`;

// The current selection on the raised list surface. The tint is split
// out because the OPEN-state dropdown trigger wears the same wash without
// being a row — it must keep the control radius (dropdownTheme's
// DROPDOWN_TRIGGER_ACTIVE_CLASS composes the tint, not this token).
export const listRowSelectedTint =
  "bg-[var(--color-accent)]/15 hover:bg-[var(--color-accent)]/15 dark:bg-[var(--color-accent)]/20 dark:hover:bg-[var(--color-accent)]/20";
export const listRowSelected = `${LIST_ROW_CLASS} ${listRowSelectedTint}`;

// The current selection on the inset sub-surface.
export const listRowSelectedInset =
  `${LIST_ROW_CLASS} bg-[var(--color-accent)]/20 hover:bg-[var(--color-accent)]/20 dark:bg-[var(--color-accent)]/25 dark:hover:bg-[var(--color-accent)]/25`;

/**
 * The ONE content card: the face of the plane above it, 14px radius, and the
 * shared elevation step (`.card-lift` / `--shadow-card`).
 *
 * It used to be a wash one step DARKER than the page (`bg-black/[0.04]`) — the
 * opposite object: a hole in a surface cannot also be something the light falls
 * under. The lift therefore comes with the rule that a card is ALWAYS brighter
 * than the plane it rests on, and the plane got pushed down to match: light
 * `--color-page-bg` now sits ≥3 points under the face in every pack (the default
 * pack: 96% under white — the relation the mobile transcript uses), so the card
 * reads as a face instead of vanishing into a white page.
 *
 * Dark keeps `--color-panel-block` (16.7% on an 8% plane — 8.7 points, the step
 * that already read).
 *
 * A card that needs to stand out gets it from its content and spacing, not from
 * a second border vocabulary. Nested sub-surfaces (a settings section body, a
 * list well inside a card) stay washes — see globals.css `.card-lift`.
 *
 * The fill is the dedicated `--color-card-face` token, not `panel-inset` or
 * `panel-block`: one number per theme pack answers "how bright is a card", and
 * every raised object (home card, task card, workflow node, node-library row,
 * library contents block) reads it through this constant. Two rungs used to be
 * in play — 100% for page-level cards and 98% for cards repeated inside a panel,
 * on the theory that an 8-point step reads as noise — but a task card and a chat
 * bubble share one screen, and the user read the two fills as two materials.
 * The step is the PLANE's job (nav 92 / page 95), never the face's — and the
 * chat bubble matches this value but keeps its own `--color-chat-bubble`,
 * so the transcript can be tuned apart from the objects — see the pins in
 * styles/chatBubbleContrast.ts.
 */
export const cardSurface =
  "overflow-hidden rounded-[14px] bg-card-face card-lift";


// ── Capsule segmented control ────────────────────────────────────────
/**
 * The ONE capsule segmented control (`components/common/CapsuleSegmented`):
 * a translucent capsule TRACK that holds 2–3 options, the current one raised
 * as a solid pill inside it. The reference reading is the right rail's
 * Workspace | Doc library switcher — an outer track, inner pills, never two
 * accent-filled buttons side by side.
 *
 * Why a shared vocabulary: the same control had been hand-rolled five times
 * (right-rail tabs, workspace/doc source, PM board/list, workflow edit/run,
 * doc ACL modes) in two different shapes — one family drew the selection as
 * a white pill in a track, the other as a solid accent button with no track,
 * so the same gesture looked like two different widgets depending on which
 * panel the user was in. The token below is the track side of that family.
 *
 * Sizes carry the density only; everything else is shared so a new site
 * cannot invent a sixth look.
 */
export const SEGMENTED_TRACK_CN =
  "inline-flex items-center rounded-full bg-black/5 p-0.5 dark:bg-black/25";

/** Density variants — `xs` for a control living inside a list row. */
export type SegmentedSize = "xs" | "sm" | "md";

export const SEGMENTED_SIZE_CN: Record<SegmentedSize, string> = {
  xs: "h-5 gap-0.5 px-2 text-10",
  sm: "h-6 gap-1 px-2.5 text-11",
  md: "h-7 gap-1 px-3 text-xs",
};

/**
 * The pill = the current option, in BOTH scopes: the card face
 * (`--color-card-face`) on the track — the pill and the cards under it are the
 * same raised material, which is the whole reason the rail's task cards were
 * moved onto that token. One physics in both scopes: the track is a well
 * (a darkening wash under `.dark` too) and the selection is the lifted face,
 * so "selected" never means "pressed down" in one theme and "raised" in the
 * other. It used to invert: the dark track was a BRIGHTENING `white/8` wash
 * (~15–23% L over any dark panel) that occupied the bright rung, so the pill
 * had to go DOWN to `panel-inset` (8%) to have any contrast — a selected
 * object drawn as a hole.
 */
export const SEGMENTED_OPTION_ACTIVE_CN =
  "bg-card-face text-text-primary shadow-sm";

/** An option that is not current: plain text on the track. */
export const SEGMENTED_OPTION_IDLE_CN =
  "text-text-tertiary hover:text-text-secondary";

/**
 * Option geometry, composed with the active/idle tokens above. `grow` lets
 * the options share the track's width (the ACL mode selector fills its card
 * at three equal thirds; a header switch hugs its labels instead).
 */
export function segmentedOptionCn(
  size: SegmentedSize = "sm",
  grow = false,
): string {
  return `inline-flex items-center justify-center whitespace-nowrap rounded-full font-semibold leading-none transition-colors ${SEGMENTED_SIZE_CN[size]}${grow ? " flex-1" : " shrink-0"}`;
}

// ── Large-avatar entity row ─────────────────────────────────────────
/**
 * The ONE geometry for a sidebar list of *entities* — bots, users,
 * projects, document libraries: a 40px avatar on the left, name over a
 * one-line meta on the right, `px-3 py-2` of air around both.
 *
 * The bots list (`AgentList`) is the reference; the PM project list and the
 * doc library rows are the same kind of thing (a container the user picks
 * and works inside), so they wear the same row instead of a hand-copied
 * near-miss. Everything numeric lives here so the four row files cannot
 * drift apart — `components/user-list/sidebarRowDensity.test.ts` pins it.
 *
 * Not for *tree* rows (doc dirs/files, file tree): those are denser on
 * purpose, because indentation — not an avatar — carries their structure.
 */
/** clean-style density: ~32px rows, 28px avatar — matches the prototype
 *  left tree (`--row-h: 32px`), not the older 40px IM-entity row. */
export const sidebarRowCn =
  "list-row list-row-loose relative flex items-center gap-2 rounded-md px-2 py-1 transition-colors duration-150";

/** Selection for `sidebarRowCn`: clean-style soft wash (not a solid accent
 *  fill — prototype left tree uses `--bg-row-active`).
 *  Deepened from `/[0.08]` + `white/10`: on the sidebar's near-white surface
 *  an 8% grey wash is ~1.5% luminance off the row background — the selected
 *  row was the same shade as the one you were hovering, so "where am I" had
 *  to be answered by reading labels instead of seeing the row. */
export const sidebarRowSelectedCn =
  "bg-black/[0.12] text-text-primary dark:bg-white/[0.14]";

/** The one avatar size in the app: `--avatar-size` in globals.css. Every face
 *  — sidebar row, chat strip, account row, chat transcript — draws at it; the
 *  only exception is the height-constrained top context capsule. */
export const AVATAR_CSS = "var(--avatar-size)";

/** The knob in px, for the few places that need a NUMBER rather than a CSS
 *  length: an avatar stack's tile math, a glyph scaled to its face. Same knob,
 *  so a stylesheet edit moves them too. The literal only covers "no stylesheet
 *  at all" (jsdom, first paint) — keep it in step with `--avatar-size` by hand;
 *  a *tested* mirror would fail on every knob tweak, which is the point of the
 *  knob. In the app the value always comes from the CSS. */
export function getAvatarPx(): number {
  if (typeof window === "undefined") return 32;
  const raw = getComputedStyle(document.documentElement)
    .getPropertyValue("--avatar-size")
    .trim();
  const px = parseFloat(raw);
  return Number.isFinite(px) ? px : 32;
}

/**
 * Line 1 — the entity's name (13px at the default base).
 *
 * ABSOLUTE step (`--ui-text-item`), not `text-xs`: the `--text-*` tokens are
 * `em` ratios, so `text-xs` inside a pane that already declares `text-xs`
 * resolves to 0.857 × 12 ≈ 10.3px — which is why the pm project names and
 * the doc library names rendered visibly smaller than the bot names in the
 * very same slot. The row must render identically wherever it is mounted,
 * so it sizes itself from the absolute step; `--ui-font-size` still scales it.
 *
 * 13px, one step above the L1 caption (12px): the tree reads "quiet section
 * heading, louder item" — the depth is carried by size + colour + indent,
 * never by shrinking the item names.
 */
export const sidebarRowTitleCn =
  "truncate font-medium text-[length:var(--ui-text-item)]";

/**
 * A tree label that is truncated to one line — the L1 section headers and the
 * L2 group banners (node / groups / Users).
 *
 * `leading-none` here used to be the whole story, and it cut the descenders
 * off: `truncate` is `overflow:hidden`, and with `line-height:1` the line box
 * is exactly one font-size tall while the glyphs' ascent+descent need ~1.25em
 * — so `g` / `j` / `p` / `y` spilled below the box and the overflow was
 * clipped. The visible symptom was "the letters look chopped at the bottom".
 *
 * `leading-normal` (1.5) puts the line box back around the glyphs. The row
 * centres the label with flex, so a taller line box stays optically centred
 * and the icons beside it do not move.
 */
export const TREE_LABEL_CN = "min-w-0 truncate leading-normal";

/**
 * Line 2 — the row's meta (latest session, description, chat tail…), 11px.
 * Same reasoning as `sidebarRowTitleCn`, and the reason `--ui-text-meta`
 * exists: `text-10` inside a 12px pane yields 8.6px, not 10px.
 */
export const sidebarRowMetaCn = "truncate text-[length:var(--ui-text-meta)]";

/**
 * Locks line 2's height even when the entity has no meta yet (a project
 * with no description, a bot with no session): without it a row without
 * meta is shorter than its neighbours and a long list goes ragged. Kept as
 * a `calc()` over `--ui-font-size` so it tracks the user's font scale.
 */
export const SIDEBAR_ROW_META_MIN_HEIGHT =
  "calc(var(--ui-font-size, 0.875rem) * 0.85 * 1.5)";

/**
 * @deprecated use `listRowSelected` — kept as an alias so the popup
 * call sites that imported `menuItemSelected` keep working.
 */
export const menuItemSelected = listRowSelected;

/**
 * @deprecated use `listRowHover` — kept as an alias so the popup call
 * sites that imported `menuItemHover` keep working.
 */
export const menuItemHover = listRowHover;

/** Dialog action button (Cancel/Save) — fixed width */
export const dialogButton =
  "control-surface w-20 rounded px-3 py-[var(--ui-btn-py)] text-xs font-medium text-center";

/**
 * Dialog primary action (Save) — SOLID button. Its hover is one darkening
 * step on the opaque fill PLUS an accent ring. An accent WASH over an opaque
 * dark button would replace the fill: white text becomes unreadable in the
 * light theme and the button's silhouette disappears in the dark one. So it
 * is the one deliberate exception to `interactiveHover` — it echoes the
 * accent without losing the block.
 */
export const dialogButtonPrimary =
  "control-surface w-20 rounded bg-btn-solid px-3 py-[var(--ui-btn-py)] text-xs font-medium text-center text-white hover:bg-btn-solid-hover hover:ring-2 hover:ring-inset hover:ring-[var(--color-accent)]/70 disabled:opacity-50";

/** Dialog secondary action (Cancel) — text button, shares the accent wash. */
export const dialogButtonSecondary =
  `control-surface w-20 rounded px-3 py-[var(--ui-btn-py)] text-xs font-medium text-center text-text-secondary ${interactiveHover}`;

// ── Interaction-card chrome ─────────────────────────────────────────

/**
 * The one card chrome: hairline shell, neutral title banner, agent-bubble
 * body. Written for `InteractionCardShell` and reused as-is by the Chat
 * execution block, whose title banner IS its collapse header and whose body
 * is the run's latest answer — a second copy of the recipe is a drift
 * waiting to happen (`chatCardChrome.test.tsx` pins the rule).
 *
 * Two title banners, one geometry: `chatCardTitleBar` is the card palette's
 * own (`--color-chat-title`, the same tone a code block's title wears), while
 * `chatCardTitleBarMuted` wears the BODY's fill (`--color-chat-bubble`) — a run's
 * banner sits in the transcript directly above its own answer, so a second fill
 * there read as two messages stacked instead of one card. The seam still draws,
 * which is what keeps the banner readable as a title.
 * The shell owns the frame only; its SHAPE belongs to the caller, because the
 * two users of it are two different objects in the transcript: an interaction
 * card is a neutral box (`rounded-md`), while the Chat execution block is a
 * BUBBLE and wears the bubble grammar — the corner nearest the avatar square,
 * the other three large (`bubbleShape.ts`). Hard-coding one radius in here is
 * how a card ends up rectangular while every message around it is aimed at its
 * speaker.
 */
export const chatCardShell = "overflow-hidden border border-chat-border";
/** The title banner's own seam, parameterized because the muted variant wears a
 *  fainter one (see `chatCardTitleBarMuted`). */
const chatCardTitleBarBase = (border: string) =>
  `fixed-radius flex w-full items-center gap-[7px] border-b ${border} px-3 py-[7px] text-left text-xs font-medium text-text`;
export const chatCardTitleBar = `${chatCardTitleBarBase("border-border-divider")} bg-chat-title`;
/** The banner's seam is the divider at half opacity: the run's title bar sits
 *  above its own answer on the SAME fill, and the full-strength line read as a
 *  hard cut between two halves of one message. */
export const chatCardTitleBarMuted = `${chatCardTitleBarBase("border-border-divider/50")} bg-chat-bubble`;
export const chatCardBody = "bg-chat-bubble px-3 py-2.5";

// ── Interaction-card buttons ────────────────────────────────────────

/**
 * The approval pair every interaction surface uses: one side of one decision
 * sits on the accent, the other stays neutral. The recipe was written in
 * `ExploreBlock` (the execution surface's tool-approval row) and copied
 * verbatim into the round card (`RoundCardActions`); a third copy would drift
 * the first time the pair changes. The accent side keeps its background as an
 * inline `var(--color-accent-strong)` — the ONE place the highlight color is
 * allowed to paint (see `chatCardChrome.test.tsx`).
 */
export const cardButtonNeutral =
  `control-surface rounded-md border border-border-strong px-2 py-0.5 text-11 font-medium text-text-secondary transition-colors ${interactiveHover} disabled:opacity-50`;

export const cardButtonAccent =
  "control-surface rounded-md px-2 py-0.5 text-11 font-medium text-white transition-opacity hover:opacity-90 disabled:opacity-50";

// ── Test result styles ──────────────────────────────────────────────

/** Test result message (success/error) */
export const testResultBase =
  "rounded-md px-3 py-[var(--ui-btn-py)] text-xs truncate";

// ── Chat banner slot ──────────────────────────────────────────────

/**
 * Wrapper class for inline banners rendered inside the chat messages scroll
 * container (DebugPausedBanner, RetryWaitBanner, …). The banner component is
 * expected to render THIS wrapper itself and `return null` when not visible,
 * so that no DOM element — and crucially, no `mt-1.5` margin — is left behind
 * when the banner is hidden. An always-rendered empty wrapper with `mt-1.5`
 * would silently push sibling content below the scroll viewport and trigger
 * a phantom scrollbar on empty sessions.
 */
export const bannerSlot =
  "mt-1.5 flex justify-center px-6";

/**
 * Composer chip — the small inline badge above the chat input ("replying to",
 * "addressing", "/active skill").
 *
 * One recipe on purpose: the chips are the same affordance on every chat
 * surface, and the accent may only ever survive here as a background WASH —
 * never as the border, never as the label. `chatChipChrome.test.tsx` pins that
 * rule against this token, so a call site cannot drift on its own.
 */
export const composerChip =
  "inline-flex items-center gap-1 rounded border border-border-outer bg-[var(--color-accent)]/10 px-1.5 py-0.5 text-xs font-medium text-text-tertiary";

export const testResultSuccess =
  "bg-ok-surface text-ok";

export const testResultError =
  "bg-danger-surface text-danger-text";
