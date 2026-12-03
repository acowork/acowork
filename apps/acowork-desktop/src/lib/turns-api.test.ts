/**
 * `turns-api.ts` — transport contract for `GET /sessions/{sid}/turns`.
 *
 * Two things are worth pinning here, and neither is the happy path:
 *
 *   - `offset=0` and `limit=0` are MEANINGFUL and must survive encoding. A
 *     truthiness check drops `offset=0` and turns "oldest turn" into "the
 *     server's default", and `limit=0` is the totals-only probe the rail uses
 *     before it draws anything.
 *   - a non-2xx answer is an error, not an empty page: an empty page means "this
 *     session has no turns past the end", and conflating the two would make a
 *     failed load look like the end of the history.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { TurnsRequestError, fetchTurns, turnsUrl } from "./turns-api";

const stubFetch = (body: unknown, status = 200) => {
    const spy = vi.fn(async () => ({
        ok: status >= 200 && status < 300,
        status,
        json: async () => body,
    }));
    vi.stubGlobal("fetch", spy);
    return spy;
};

afterEach(() => {
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
});

describe("turnsUrl", () => {
    it("sends previews only when asked — the flag is what charges the server a read", () => {
        const url = turnsUrl("a", "s", { offset: 2, limit: 3, rows: false, previews: true });
        expect(url).toContain("previews=true");
        expect(url).toContain("rows=false");
        expect(turnsUrl("a", "s", { offset: 2, limit: 3, rows: false })).not.toContain("previews");
    });

    it("keeps offset=0 and limit=0 (both are meaningful, neither is 'absent')", () => {
        const url = turnsUrl("agent-1", "s-1", { offset: 0, limit: 0 });
        expect(url).toContain("offset=0");
        expect(url).toContain("limit=0");
    });

    it("omits parameters the caller did not set, so the server default applies", () => {
        const url = turnsUrl("agent-1", "s-1", {});
        expect(url).not.toContain("offset=");
        expect(url).not.toContain("limit=");
        expect(url).not.toContain("groups=");
        expect(url).not.toContain("?");
    });

    it("passes the grouping through and escapes both ids", () => {
        const url = turnsUrl("agent/1", "s 1", { offset: 4, limit: 2, groups: "stub" });
        expect(url).toContain("/api/agents/agent%2F1/sessions/s%201/turns");
        expect(url).toContain("offset=4");
        expect(url).toContain("limit=2");
        expect(url).toContain("groups=stub");
    });
});

describe("fetchTurns", () => {
    it("returns the parsed envelope verbatim (no client-side reshaping)", async () => {
        const body = {
            session_id: "s-1",
            turns: [
                {
                    turn_index: 2,
                    turn_key: "m-7",
                    start: 7,
                    end: 12,
                    message_count: 5,
                    complete: true,
                    rows: [{ id: "m-7" }],
                },
            ],
            offset: 2,
            limit: 1,
            turn_total: 9,
            message_total: 40,
            count: 1,
            grouped: true,
        };
        const spy = stubFetch(body);
        const result = await fetchTurns("agent-1", "s-1", { offset: 2, limit: 1, groups: "stub" });
        expect(spy).toHaveBeenCalledTimes(1);
        expect(result).toEqual(body);
        expect(result.turn_total).toBe(9);
    });

    it("reports a non-2xx answer as an error instead of an empty page", async () => {
        stubFetch({ error: "boom" }, 500);
        await expect(fetchTurns("agent-1", "s-1", { limit: 1 })).rejects.toBeInstanceOf(
            TurnsRequestError,
        );
    });

    it("carries the status so a caller can tell a denial from a transient failure", async () => {
        stubFetch({}, 403);
        await expect(fetchTurns("agent-1", "s-1")).rejects.toMatchObject({ status: 403 });
    });
});