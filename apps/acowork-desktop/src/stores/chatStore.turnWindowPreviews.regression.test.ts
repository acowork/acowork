/**
 * Regression — a turn reached by CLICKING a mark came back without a preview.
 *
 * `loadTurnWindow` is the click path: it fetches the rows of the turn the reader
 * picked, which is also the turn they are about to hover. It asked for
 * `groups=stub` only, so the page carried spans and rows but no `preview`, and
 * the ledger stored those turns without one. Nothing re-asks afterwards — the
 * span is already known, so the index sync counts the turn as done — and the
 * navigation bubble for every turn above the tail stayed empty for the rest of
 * the session. The symptom was "click up a few times and the summary box goes
 * blank".
 *
 * The rule pinned here: every read that can teach the ledger a turn asks for its
 * preview while the Runtime projects previews at all.
 */
import { describe, it, expect, vi, afterEach } from "vitest";
import { useChatStore } from "./chatStore";

const AGENT = "com.test.Agent";
const SESSION = "sess-turn-window-previews";

/** One turn page for turn 3, answered the way the Runtime answers `previews=true`. */
function stubTurnsPage() {
    const urls: string[] = [];
    vi.stubGlobal(
        "fetch",
        vi.fn(async (url: string) => {
            urls.push(String(url));
            return new Response(
                JSON.stringify({
                    turn_total: 40,
                    message_total: 400,
                    turns: [
                        {
                            turn_index: 3,
                            turn_key: "m30",
                            start: 30,
                            end: 40,
                            message_count: 10,
                            complete: true,
                            preview: { user: "the third exchange" },
                            rows: [],
                        },
                    ],
                }),
                { status: 200, headers: { "content-type": "application/json" } },
            );
        }),
    );
    return urls;
}

afterEach(() => {
    vi.unstubAllGlobals();
});

describe("loadTurnWindow (the click path)", () => {
    it("asks for the PREVIEW with the rows, so the bubble is not born empty", async () => {
        const urls = stubTurnsPage();
        await useChatStore.getState().loadTurnWindow(AGENT, SESSION, 3);
        expect(urls).toHaveLength(1);
        const url = urls[0]!;
        expect(url).toContain("offset=3");
        expect(url).toContain("previews=true");
        // … and the rows are still asked for: this page IS what gets rendered.
        expect(url).not.toContain("rows=false");
    });
});
