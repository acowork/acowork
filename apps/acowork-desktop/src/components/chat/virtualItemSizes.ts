/**
 * Which virtual items the virtualizer currently believes are zero pixels tall.
 *
 * ## Why this filter exists
 *
 * `@tanstack/virtual-core` keeps a per-key `itemSizeCache` and prefers it over
 * the DOM: `measureElement(el)` calls `resizeItem(index, options.measureElement(el))`,
 * and the default `options.measureElement` answers with the CACHED size whenever
 * one exists (`dist/esm/index.js`, `measureElement`).  A wrong cached size is
 * therefore self-confirming — `delta === 0`, nothing is written, and calling
 * `measureElement` again cannot repair it.
 *
 * A single 0 sows that state: a row measured while its pane had no layout
 * (session switch, hidden tab) writes 0, and the row's own box never *changes*
 * afterwards, so the ResizeObserver has no transition to report either.  The
 * row is frozen at 0px, everything below it shifts up by its real height, and
 * the deliverables row renders on top of the assistant bubble.
 *
 * `VirtualMessageList` answers this by reading `offsetHeight` in its own
 * `measureElement` option (so a re-measure always overwrites the cache with the
 * truth), by refusing to measure zero-height elements, and by re-measuring the
 * rows this filter returns — located in the DOM, not through
 * `virtualizer.elementsCache`, because a row that was never measured has no
 * cache entry precisely when it is the broken one.
 *
 * Kept pure and DOM-free so the rule is unit-tested rather than inferred from a
 * screenshot: the caller supplies the items and performs the measurement.
 */
export interface SizedVirtualItem {
  index: number;
  size: number;
}

/** Items whose recorded size is 0 (or unusable) and so need a real measurement.
 *
 *  An empty result is the normal case and the reason this runs on every
 *  commit: no zero-sized item means no DOM read at all.
 */
export function zeroSizedItems<T extends SizedVirtualItem>(items: readonly T[]): T[] {
  return items.filter((item) => !(item.size > 0));
}