import {
  TRANSCRIPT_BOTTOM_SPACE_RATIO,
  bottomSpaceCssLength,
} from "../../lib/transcriptBottomSpace";

export interface TranscriptBottomSpaceProps {
  /** Share of the chat area's height kept blank. Defaults to a third. */
  ratio?: number;
}

/**
 * The blank block below a chat transcript's last row.
 *
 * It must be rendered INSIDE the scroll container, AFTER the transcript —
 * that is what makes it part of the scrollable content, and therefore part
 * of the bottom every anchor writes to. Placed before the transcript it
 * would push the history down instead; placed outside the container it
 * would be invisible to the scroll maths entirely.
 *
 * Purely presentational: the geometry — and the "distance to the last row"
 * rule every scroll judgement reads — lives in ../../lib/transcriptBottomSpace.ts.
 */
export function TranscriptBottomSpace({
  ratio = TRANSCRIPT_BOTTOM_SPACE_RATIO,
}: TranscriptBottomSpaceProps) {
  return (
    <div
      aria-hidden="true"
      data-testid="transcript-bottom-space"
      style={{ height: bottomSpaceCssLength(ratio) }}
    />
  );
}
