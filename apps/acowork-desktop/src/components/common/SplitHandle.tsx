/**
 * SplitHandle — vertical drag handle separating a fixed-width left column
 * from a fluid right area (Projects list / Docs tree, …).
 *
 * The markup intentionally mirrors the chat AgentList↔ChatPanel resize
 * handle in AppLayout so every split view in the app shares one visual
 * grammar — and it *shares the values* too, not just the look: the gap and
 * the pill come from `layoutGeometry.ts`, which reads them from
 * `globals.css`. The two used to be written out separately (`w-0.5` here,
 * `w-1` there), which is how the chat row and the pm row drifted 2px apart
 * and switching views nudged the layout sideways.
 */
import { splitHandleClass, splitHandleHitClass } from "../layout/layoutGeometry";

interface SplitHandleProps {
  onMouseDown: (e: React.MouseEvent<HTMLElement>) => void;
  ariaLabel: string;
}

export function SplitHandle({ onMouseDown, ariaLabel }: SplitHandleProps) {
  return (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label={ariaLabel}
      onMouseDown={onMouseDown}
      className={splitHandleClass}
    >
      <div className={splitHandleHitClass} />
    </div>
  );
}
