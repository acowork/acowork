/**
 * The one token every transcript scroll viewport carries.
 *
 * ## Why `overflow-anchor: none` is mandatory here
 *
 * On every chat surface JS owns the reading position: the virtualizer anchors
 * to a block id (`anchorTo: "end"`, ./VirtualMessageList.tsx) and
 * `useScrollController` restores a browsing position after a page load. The
 * browser's native scroll anchoring is a SECOND mechanism doing the same job:
 * when content above the viewport changes it silently adjusts `scrollTop`
 * inside a frame that runs no React render, so nothing in the app can observe
 * it. Two compensations cannot both own the viewport — they disagree by a few
 * pixels and the reader sees one small down-then-up beat on the frame the
 * session finishes loading.
 *
 * That is not a theoretical hazard: the token had been copied by hand onto the
 * exec and group surfaces and was missing on `ChatPanel`'s transcript, which is
 * exactly the surface that anchors hardest, and the residual jump survived
 * every other fix until it was added. One declaration, imported by all three,
 * is what keeps the copies from drifting apart again — the guard test is
 * ./transcriptViewportClass.test.ts.
 *
 * ## What this module is NOT
 *
 * It is not a class list for the viewport. Each surface keeps its own padding
 * and layout classes; only the anchoring policy is shared, because only the
 * anchoring policy is a contract between the app and the browser.
 */
export const TRANSCRIPT_VIEWPORT_ANCHOR_CLASS = "[overflow-anchor:none]";