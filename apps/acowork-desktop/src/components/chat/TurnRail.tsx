/**
 * The turn rail — a transcript's navigation, in turns instead of scroll
 * fractions.
 *
 * A proportional scrollbar answers "where am I" in a unit nobody reads in: 60%
 * of a conversation means nothing, and on a transcript whose items keep changing
 * height (streaming text, mermaid, code highlighting, folds opening) it is not
 * even a stable number. One mark per turn answers the question a reader actually
 * has — "which exchange am I in, and how far back is that one" — and gives a
 * click target that cannot drift, because it names a turn rather than a pixel
 * (./turnLedger.ts).
 *
 * ## The window, and why the rail slides
 *
 * At thirty marks a rail is a readable index; at three hundred it is a grey edge
 * with no aim. So the rail shows a WINDOW of `RAIL_MAX_MARKS` and the window
 * slides: activating a mark centres it, which pulls ten more into view on the
 * far side, and clicking those walks the window up (or down) the history until
 * it reaches the first (or last) turn. The reader's own scrolling moves it too —
 * the turn under the viewport is always the window's anchor, so the rail reflects
 * the transcript instead of drifting from it.
 *
 * Presentation only: it renders marks for the window it is handed and reports the
 * clicked turn. Which turn is active, and where its transcript position is, stay
 * with the caller (VirtualMessageList's visible range), so the rail can be
 * asserted without a scroll container.
 */
import { forwardRef, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { createCoalesced } from "../../lib/frameBudget";
import { RAIL_MAX_MARKS, railWindow } from "./railWindow";
import type { RailMark } from "./turnLedger";
import { RAIL_MAGNIFY_MAX_SCALE, isPinReleased, magnificationAt, scaleAtCentre } from "./railMagnification";
import type { TurnPreviewText } from "./turnLedger";

/** Row pitch of one mark, in px — the marks tile the strip with no gap, so this
 *  is also the distance the whole column travels when the window slides.
 *  Dense on purpose: one third tighter than the first cut, which fits a whole
 *  30-mark history in an ordinary pane height. */
export const RAIL_ROW_PITCH_PX = 9;

/**
 * The rows a pointer can actually be over: the ones inside the clipping
 * viewport.
 *
 * The strip keeps half a window of rows rendered on each side so a move has
 * something to draw at its leading edge (see the window geometry below), and
 * those rows are clipped — but their rects still exist, so "the row nearest the
 * pointer" would happily name a row nobody can see, and a click in the rail's
 * padding would jump half a window. Filtering by the viewport is what keeps the
 * hit surface equal to the visible strip.
 */
function rowsInViewport(el: HTMLElement): HTMLElement[] {
  const all = Array.from(el.querySelectorAll<HTMLElement>("[data-turn-index]"));
  const viewport = el.querySelector<HTMLElement>('[data-testid="turn-rail-viewport"]');
  const box = viewport?.getBoundingClientRect();
  // No viewport, or one that cannot be measured: filtering would leave the strip
  // with no hit surface at all, which is worse than naming a clipped row.
  if (!box || box.height === 0) return all;
  return all.filter((row) => {
    const rect = row.getBoundingClientRect();
    return rect.bottom > box.top && rect.top < box.bottom;
  });
}

export interface TurnRailProps {
  /**
   * Every turn of the SESSION, in order — from the server-backed ledger, not
   * from the loaded block window. A mark therefore addresses a turn index, and
   * an index is a real address even when its rows were never fetched
   * (`RailMark.loaded === false`): clicking it is what loads them.
   */
  marks: readonly RailMark[];
  /** Index of the turn under the viewport, or null while nothing is visible. */
  activeIndex: number | null;
  /** Activation — the caller scrolls that turn into view, loading it if needed. */
  onSelectTurn: (turnIndex: number) => void;
  /**
   * Text to show in the hover bubble for a turn index, or null for no bubble.
   * The rail renders it and owns nothing about the content: extracting a turn's
   * opening lines needs the block window, which the caller already holds.
   */
  previewOf?: (turnIndex: number) => TurnPreviewText | null;
  /** Marks per window. Defaults to `RAIL_MAX_MARKS`. */
  maxMarks?: number;
  className?: string;
}

/** How long the column takes to travel after a CLICK re-centres the window. */
export const RAIL_TRAVEL_MS = 1000;

/**
 * `ease-out-quint`: fast away, long settle. The column covers up to fifteen rows,
 * and a linear travel of that distance reads as a scroll wheel, not a move.
 */
function easeOutQuint(t: number): number {
  return 1 - (1 - t) ** 5;
}

/** What the caller drives (see `setOffsetPx` above): the rail is a view. */
export interface TurnRailHandle {
  /** Draw the marks `px` away from their laid-out position (0 = at rest). */
  setOffsetPx(px: number): void;
}

export const TurnRail = forwardRef<TurnRailHandle, TurnRailProps>(function TurnRail(
  { marks, activeIndex, onSelectTurn, previewOf, maxMarks = RAIL_MAX_MARKS, className },
  ref,
) {
  const { t } = useTranslation();
  const turns = marks;
  // The window is anchored on `activeIndex` — and "active" is the CALLER's
  // answer, including its own click pin: a click must reach the centre before
  // the transcript has scrolled there, or the window would snap back for the one
  // frame between the click and the new visible range. Keeping that pin in the
  // caller is what makes it releasable: only the caller sees the wheel / the
  // pointer-down that means "the reader has taken over", so a pin held HERE
  // would survive the reader scrolling and leave the rail parked on a mark they
  // are no longer reading.
  const { start, shown } = railWindow(turns.length, activeIndex, maxMarks);
  // A window that slides must not slide ROWS OUT OF SIGHT. The marks are drawn
  // once, at their distance from the window's start, and the whole column is
  // translated for the length of a move — so the rows that are leaving, and the
  // rows that are arriving, have to be in the DOM for that second, or the strip
  // shows a hole at the moving edge and dashes hanging out of the pane with
  // nothing to clip them. Both are handled here, by geometry rather than by
  // bookkeeping: half a window of slack on each side (a move is never more than
  // half a window), and a fixed-height viewport that clips what is still outside
  // it. Rendering more marks than the window is the price of a continuous move;
  // they are clipped, not layout, so the cost is DOM nodes and nothing else.
  const slack = Math.ceil(shown / 2);
  const from = Math.max(0, start - slack);
  const to = Math.min(turns.length, start + shown + slack);
  const rows = turns.slice(from, to);
  // The strip has TWO displacements, and they are different gestures.
  //
  //   1. SCROLLING — driven, never animated. How far the column has travelled
  //      into the current turn is the reader's position (the caller measures it
  //      and hands it in through `setOffsetPx`), so the marks are drawn exactly
  //      where the reader is. Pixel for pixel, no tween to fall behind.
  //   2. A CLICK — a JUMP by up to half a window, because the clicked turn has to
  //      reach the centre. Nothing continuous can express that: the marks are
  //      re-laid out on the other side of the move. So it is compensated — the
  //      column is first drawn where it WAS (`-delta * pitch`), then travels home
  //      over `RAIL_TRAVEL_MS`. The hump rides it, because it is anchored to its
  //      mark's row rather than to the pointer.
  //
  // The two add up into one transform, which is why they cannot fight: the scroll
  // term is a base, the click term is a decaying overlay.
  const marksRef = useRef<HTMLDivElement | null>(null);
  const basePxRef = useRef(0);
  const travelPxRef = useRef(0);
  const travelRafRef = useRef(0);
  const writeTransform = () => {
    const el = marksRef.current;
    if (el === null) return;
    const px = basePxRef.current + travelPxRef.current;
    el.style.transform = px === 0 ? "" : `translateY(${px}px)`;
  };
  useImperativeHandle(
    ref,
    (): TurnRailHandle => ({
      setOffsetPx(px: number) {
        basePxRef.current = px;
        writeTransform();
      },
    }),
    [],
  );
  const prevStartRef = useRef(start);
  useLayoutEffect(() => {
    const prev = prevStartRef.current;
    prevStartRef.current = start;
    const delta = start - prev;
    if (travelRafRef.current !== 0) {
      cancelAnimationFrame(travelRafRef.current);
      travelRafRef.current = 0;
    }
    // One row is what scrolling does — the caller's base offset already carries
    // it, and adding travel here would double-count the move. A shift wider than
    // the window is a different session (or a reset), which must simply appear.
    if (Math.abs(delta) <= 1 || Math.abs(delta) > maxMarks) {
      travelPxRef.current = 0;
      writeTransform();
      return;
    }
    let origin: number | null = null;
    const step = (now: number) => {
      if (origin === null) origin = now;
      const t = Math.min(1, (now - (origin as number)) / RAIL_TRAVEL_MS);
      travelPxRef.current = delta * RAIL_ROW_PITCH_PX * (1 - easeOutQuint(t));
      writeTransform();
      if (t < 1) {
        travelRafRef.current = requestAnimationFrame(step);
      } else {
        travelPxRef.current = 0;
        travelRafRef.current = 0;
        writeTransform();
      }
    };
    travelPxRef.current = delta * RAIL_ROW_PITCH_PX;
    writeTransform();
    travelRafRef.current = requestAnimationFrame(step);
    return () => {
      if (travelRafRef.current !== 0) {
        cancelAnimationFrame(travelRafRef.current);
        travelRafRef.current = 0;
      }
    };
  }, [start, maxMarks]);

  // Dock-style magnification: the pointer's position — not a hovered mark — is
  // the input, so the strip answers as one continuous gesture (see
  // ./railMagnification.ts). `null` = pointer away = every mark at 1.
  // The pointer's own position decides every mark's scale, measured against each
  // mark's REAL centre (its box, not an assumed pitch — the marks do not fill the
  // strip, the gaps and the centring do). That is what keeps the hump under the
  // cursor instead of a few marks above it.
  // Keyed by TURN INDEX, never by position in the rendered list: the list is the
  // window plus half a window of slack on each side, so its length and its first
  // row change every time the window moves — and a positional array then applies
  // the pointer's scales to the wrong rows, which reads as the hump sitting
  // fifteen rows above the cursor. A turn index is the row's identity.
  const scalesRef = useRef<Map<number, number>>(new Map());
  const [, forceScaleRender] = useState(0);
  // A CLICK keeps its hump. Hover magnification is a function of the pointer's
  // pixel position, so the moment the window slides the hump would smear across
  // the marks that travel underneath it — the click would look like it fizzled
  // out instead of moving the chosen exchange to the centre. After a click the
  // hump is anchored to the ROW (by turn key, in row units), so it rides the
  // sliding column to the centre and stays there until the pointer moves again.
  const [pinnedKey, setPinnedKey] = useState<number | null>(null);
  const pinOriginRef = useRef<{ x: number; y: number } | null>(null);
  const pinnedOffset =
    pinnedKey === null
      ? -1
      : rows.findIndex((turn) => turn.turnIndex === pinnedKey);
  const scaleFor = (turn: RailMark) => {
    if (pinnedOffset >= 0) {
      // Row units, not pixels: the anchor survives the window slide because the
      // marks are one uniform pitch apart.
      const offset = rows.findIndex((row) => row.turnIndex === turn.turnIndex);
      return offset < 0 ? 1 : magnificationAt((offset - pinnedOffset) * RAIL_ROW_PITCH_PX);
    }
    return scalesRef.current.get(turn.turnIndex) ?? 1;
  };
  // The bubble follows the row under the pointer, not the pointer itself: it
  // names an exchange, so it must sit beside that exchange's mark.
  const [hovered, setHovered] = useState<{ key: number; top: number } | null>(null);
  const updateHovered = (rows: HTMLElement[], pointerY: number, stripTop: number) => {
    let best: HTMLElement | null = null;
    let bestDistance = Number.POSITIVE_INFINITY;
    let bestTop = 0;
    for (const row of rows) {
      const rect = row.getBoundingClientRect();
      const centre = rect.top + rect.height / 2;
      const distance = Math.abs(pointerY - centre);
      if (distance < bestDistance) {
        best = row;
        bestDistance = distance;
        bestTop = centre - stripTop;
      }
    }
    const raw = best?.dataset.turnIndex;
    const turnIndex = raw === undefined ? null : Number(raw);
    if (turnIndex === null) {
      setHovered((prevState) => (prevState === null ? prevState : null));
      return;
    }
    // Identity-preserving: the same row stays the same hovered value, so an
    // unchanged pointer position costs no re-render at all.
    setHovered((prevState) => (prevState && prevState.key === turnIndex ? prevState : { key: turnIndex, top: bestTop }));
  };
  /**
   * The magnification pass, wound through the commit budget (lib/frameBudget):
   * a 1000 Hz mouse fires `pointermove` ~1000 times/s and a trackpad ~120, and
   * this pass costs a `getBoundingClientRect` per visible mark PLUS a fresh Map
   * per event. Once per event that is layout thrash and garbage for a hump that
   * cannot repaint faster than a frame anyway, so the measurement itself moved
   * into the flush: per event this handler now only records where the pointer
   * is. The pin release stays immediate — it is a discrete gesture, not a
   * stream.
   */
  const stripRef = useRef<HTMLDivElement | null>(null);
  const pointerYRef = useRef(0);
  const magnify = useMemo(
    () =>
      createCoalesced(() => {
        const strip = stripRef.current;
        if (!strip) return;
        const pointerY = pointerYRef.current;
        // The rows are inside the sliding wrapper, so the strip's direct
        // children are no longer the marks: resolve them by their own
        // attribute, in DOM order.
        const visible = rowsInViewport(strip);
        if (visible.length === 0) return;
        const next = new Map<number, number>();
        for (const row of visible) {
          const turnIndex = Number(row.dataset.turnIndex);
          const rect = row.getBoundingClientRect();
          next.set(turnIndex, scaleAtCentre(rect.top + rect.height / 2, pointerY));
        }
        const prev = scalesRef.current;
        let changed = next.size !== prev.size;
        if (!changed) {
          for (const [turnIndex, scale] of next) {
            const before = prev.get(turnIndex);
            if (before === undefined || Math.abs(before - scale) >= 0.002) {
              changed = true;
              break;
            }
          }
        }
        // Still track the pointer for the bubble: the row under it changes even
        // when every scale is already settled at 1.
        if (changed) {
          scalesRef.current = next;
          forceScaleRender((n) => n + 1);
        }
        updateHovered(visible, pointerY, strip.getBoundingClientRect().top);
      }),
    // The pass reads refs and stable setters only; the row geometry is measured
    // inside the flush, so it needs no dependency of its own.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [],
  );
  useEffect(() => () => magnify.cancel(), [magnify]);

  const onPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const origin = pinOriginRef.current;
    if (isPinReleased(origin, { x: e.clientX, y: e.clientY })) {
      // The reader took the pointer back: drop the pinned hump and go back to
      // following the cursor.
      pinOriginRef.current = null;
      setPinnedKey(null);
    }
    pointerYRef.current = e.clientY;
    magnify.call();
  };
  const preview = hovered !== null && previewOf ? previewOf(hovered.key) : null;
  if (turns.length === 0 || shown === 0) return null;

  return (
    <div
      className={cn("flex h-full flex-col items-end justify-center", className)}
      role="navigation"
      aria-label={t("chatPanel.turnRailLabel")}
      data-testid="turn-rail"
      ref={stripRef}
      onPointerMove={onPointerMove}
      // The rows tile the column, but at a 9px pitch a click can land on the
      // 2px gap the strip itself owns (or on the strip's padding) and do
      // nothing. Resolve such a click to the NEAREST row, so the whole column is
      // a hit surface no matter how dense the marks get.
      onClick={(e) => {
        if ((e.target as HTMLElement).closest("[data-turn-index]")) return;
        const rows = rowsInViewport(e.currentTarget);
        if (rows.length === 0) return;
        let best = rows[0]!;
        let bestDistance = Number.POSITIVE_INFINITY;
        for (const row of rows) {
          const rect = row.getBoundingClientRect();
          const distance = Math.abs(e.clientY - (rect.top + rect.height / 2));
          if (distance < bestDistance) {
            best = row;
            bestDistance = distance;
          }
        }
        best.click();
      }}
      onPointerLeave={() => {
        // Drop any flush still queued for this frame: it would re-install the
        // marks this handler is about to clear.
        magnify.cancel();
        setHovered((prevState) => (prevState === null ? prevState : null));
        if (scalesRef.current.size === 0) return;
        scalesRef.current = new Map();
        forceScaleRender((n) => n + 1);
      }}
    >
      {preview && hovered && (
        // FIXED size on purpose: a bubble that grows with its text reflows while
        // the pointer travels down the column and pulls the eye off the rail.
        // `pointer-events-none` so it can never steal the click it describes.
        <div
          data-testid="turn-rail-preview"
          aria-hidden="true"
          // The SAME material as every dialog and context menu
          // (`DROPDOWN_PANEL_CLASS`, ConfirmDialog): `bg-modal-surface` +
          // `border-border-outer` + `shadow-xl`. A one-off tint here read as a
          // different widget, and an alpha border on a CSS-variable colour fell
          // back to `currentColor` — a white outline in dark mode.
          className="pointer-events-none absolute right-full z-20 mr-3 h-[104px] w-[320px] overflow-hidden rounded-md border border-border-outer bg-modal-surface px-3 py-2 text-left shadow-xl"
          style={{ top: hovered.top, transform: "translateY(-50%)" }}
        >
          {/* The message that OPENED the turn — the same thing the mark is
              addressed by, so the bubble can never disagree with the mark. The
              reply used to sit under it, but "the last assistant row" is not
              where a turn ends when a notice or a tool row follows, and a wrong
              second line in a fixed-size bubble is worse than none. */}
          <p className="line-clamp-5 text-xs font-medium leading-5 text-text-primary">
            {preview.user}
          </p>
        </div>
      )}
      <div
        // The window's own box: exactly `shown` rows tall, clipping everything
        // outside it. A row on its way in or out is drawn but not seen until it
        // crosses this edge, which is what makes a move read as the transcript
        // scrolling past the index rather than as the index jumping.
        className="relative w-full overflow-hidden"
        style={{ height: shown * RAIL_ROW_PITCH_PX }}
        data-testid="turn-rail-viewport"
        data-window-start={start}
        data-window-shown={shown}
      >
      <div
        ref={marksRef}
        // No transition class and no transform in the JSX: the slide is an
        // animation the effect above runs on the element itself (see the reason
        // there), so a re-render cannot cancel it half way.
        className="absolute inset-0"
        data-testid="turn-rail-marks"
      >
      {rows.map((turn) => {
        // Identity is the SESSION turn index, which is why a mark survives the
        // window sliding: the same exchange keeps the same key in the list.
        const active = turn.turnIndex === activeIndex;
        // Scale, not size: a transform never reflows the strip, so the marks
        // cannot push each other around while the pointer moves.
        const scale = scaleFor(turn);
        // The hump is not only length: the marks nearest the pointer also come
        // forward (opacity), which is what makes the falloff read as one shape
        // rather than as "some dashes happen to be longer".
        const closeness = Math.max(0, Math.min(1, (scale - 1) / (RAIL_MAGNIFY_MAX_SCALE - 1)));
        return (
          <button
            key={turn.turnIndex}
            type="button"
            onClick={(e) => {
              setPinnedKey(turn.turnIndex);
              pinOriginRef.current = { x: e.clientX, y: e.clientY };
              onSelectTurn(turn.turnIndex);
            }}
            // The BUTTON is the hit area, not the dash: a 2px line is unhittable
            // at speed, and a click between two dashes used to fall through to
            // the transcript. One row per turn, full pitch, no gaps — so every
            // pixel of the strip belongs to exactly one turn and the mark you
            // hit is the mark you aimed at.
            // Placed by DISTANCE FROM THE WINDOW START, not by DOM order: a row
            // keeps its address while the window moves, so the translate that
            // animates a move lands it where the reader already saw it, and the
            // rows outside the window sit above/below by exactly their distance
            // (negative tops included — the viewport clips them).
            className="group/mark absolute left-0 right-0 flex w-full items-center justify-end"
            style={{ top: (turn.turnIndex - start) * RAIL_ROW_PITCH_PX, height: RAIL_ROW_PITCH_PX }}
            aria-current={active ? "true" : undefined}
            aria-label={t("chatPanel.turnRailItem", { index: turn.turnIndex + 1 })}
            data-turn-index={turn.turnIndex}
            data-turn-loaded={turn.loaded ? "true" : "false"}
          >
            {/* The match head: the active turn gets a dot at its dash's left end,
                so "which exchange am I in" is answered by a SHAPE and not only by
                contrast — a 2px dash one step brighter is easy to lose in a
                column of 30. Accent-coloured, because it is a position marker,
                not text. Its gap absorbs the dash's magnification (the dash
                scales leftwards from a right anchor), so the head stays at the
                tip instead of being covered by its own line. */}
            {active && (
              <span
                aria-hidden
                data-testid="turn-rail-head"
                className="h-[3px] w-[3px] shrink-0 rounded-full bg-[var(--color-accent)]"
                style={{
                  marginRight: 2 + 7 * (scale - 1),
                  transition: "margin-right 90ms ease-out",
                }}
              />
            )}
            {/* The visible dash. Colour comes from the THEME's text tokens and is
                painted with `currentColor`: a hard-coded grey is invisible in one
                of the two modes, and the rail's only job is legible in both. */}
            <span
              aria-hidden
              // Same LENGTH in both states — the active turn is told apart by
              // CONTRAST, not by a longer dash, so the column reads as an even
              // index and the eye finds the current exchange by brightness.
              className={cn(
                "block h-[2px] w-[7px] shrink-0 rounded-full transition-colors duration-150",
                active ? "text-text-primary" : "text-text-tertiary",
                // A turn whose rows are not loaded yet is still a target (its
                // click fetches them) but must not pretend to be readable
                // content: at 60% the column still reads as an index of the
                // whole session, with the loaded part visibly solid.
                !turn.loaded && "opacity-60",
              )}
              style={{
                backgroundColor: "currentColor",
                // Scale, not height: a transform never reflows the strip, so the
                // marks cannot push each other around while the pointer moves.
                // scaleX: the bulge is a LENGTH, the dash's thickness never grows.
                transform: `scaleX(${scale.toFixed(3)})`,
                transformOrigin: "right center",
                // The hump is not only length: the marks nearest the pointer also
                // come forward, which is what makes the falloff read as one shape.
                opacity: (active ? 0.85 : 0.3) + (active ? 0.15 : 0.7) * closeness,
                transition: "transform 90ms ease-out, opacity 90ms ease-out",
              }}
            />
          </button>
        );
      })}
      </div>
      </div>
    </div>
  );
});
