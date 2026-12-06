/**
 * panelRegion — "this element belongs to the floating panel's region".
 *
 * The right panel's hover drawer is an overlay: a floating copy of a panel
 * that the layout keeps collapsed. Two things break the naive "is the
 * pointer over the drawer?" question:
 *
 *   - the drawer itself is one element, but
 *   - a CONTEXT MENU opened inside it is portalled to `document.body`, so it
 *     leaves the drawer geometrically while staying part of it. A menu the
 *     reader opened on a workspace file IS the workspace panel's surface;
 *     the drawer must not retract while the pointer is choosing an item.
 *
 * So the region is marked, not measured: the drawer and every menu opened
 * inside it carry `data-panel-region`, and the drawer asks "did the pointer
 * leave the region?" instead of "did the pointer leave my box?".
 *
 * A pure DOM helper rather than a store flag: the question is asked on
 * every pointer move, and the answer is a property of the event target.
 */

/** The attribute that marks an element as part of the panel's region. */
const PANEL_REGION_ATTR = "data-panel-region";

/**
 * Is this event target inside the panel's region?
 *
 * `relatedTarget` is the element the pointer came FROM (or went TO) — the
 * question "did the pointer move into the region?" is answered with it.
 */
export function inPanelRegion(target: EventTarget | null): boolean {
  return (
    target instanceof Element &&
    target.closest(`[${PANEL_REGION_ATTR}]`) !== null
  );
}
