/**
 * Turn-based transcript paging — the transport half of the turn rail.
 *
 * `GET /sessions/{sid}/turns` is the one endpoint that answers "which turns
 * exist, and which rows does turn k cover". The split it implements, and that
 * this module must not blur:
 *
 *   - **the server owns the turn sequence** — where a turn starts and ends in
 *     raw row coordinates, its key, and how many turns the session has;
 *   - **the client owns every display decision** — how many turns fill a page,
 *     which marks the rail shows, what `limit` to ask for.
 *
 * So there is deliberately no page-size constant and no windowing here: this
 * module takes `offset` (turns) and `limit` (turns) verbatim and returns what
 * the server said. Callers that need a policy get it from
 * `components/chat/turnLedger.ts`, which is where the rail's rules live.
 *
 * `limit: 0` is a supported request and means "envelope only": the response
 * carries `turnTotal` / `messageTotal` and no turns. That is how a surface sizes
 * its own turn window without downloading a single row.
 *
 * Plain `fetch`, no token plumbing: the path is under `/api/`, so the app-wide
 * interceptor ([authFetch.ts](authFetch.ts)) attaches the bearer and replays a
 * 401 after refresh. Threading a token through here would be a second, weaker
 * copy of that.
 */
import { getGatewayUrl } from "./config";

/** One turn as it arrives on the wire. */
export interface TurnsWireTurn {
    /** Position in the session's turn sequence (0 = oldest). */
    turn_index: number;
    /** `id` of the turn's first visible row — the navigation key. */
    turn_key: string;
    /** First raw row coordinate (inclusive). */
    start: number;
    /** One past the last raw row coordinate (exclusive). */
    end: number;
    /** Raw rows in the turn (`end - start`). */
    message_count: number;
    /** `false` when the server cut the rows at its transport ceiling. */
    complete: boolean;
    /** Text a navigation bubble shows, present only when `previews=true`. */
    preview?: TurnsWirePreview;
    /** The turn's rows — the SAME shape a `/messages` page row has. */
    rows: unknown[];
}

/**
 * A turn in words — the projection `previews=true` adds.
 *
 * Both fields arrive already clipped to the server's wire budget: the bubble has
 * a FIXED size, so the text must not grow with the content, and the client is
 * not the place to decide how much of a reply fits.
 */
export interface TurnsWirePreview {
    /** The turn's opening human message (empty when it has none). */
    user: string;
}

/** A `GET /turns` response. Totals describe the WHOLE session. */
export interface TurnsWireResponse {
    session_id: string;
    turns: TurnsWireTurn[];
    /** Echo of the requested first turn (clamped by the server). */
    offset: number;
    /** Echo of the effective turn span. */
    limit: number;
    /** Turns in the whole session — independent of `offset`/`limit`. */
    turn_total: number;
    /** Raw rows in the whole session. */
    message_total: number;
    /** Turns actually present in `turns`. */
    count: number;
    /** `true` when rows were projected through the explore-stub collapse. */
    grouped?: boolean;
}

/** Row projection: what the transcript renders vs. what is stored. */
export type TurnsGrouping = "stub" | "raw";

export interface FetchTurnsOptions {
    /** First turn to return, counted from the oldest (0-based). */
    offset?: number;
    /** How many consecutive turns (0 = envelope only). */
    limit?: number;
    /** Row projection; the transcript surface asks for `stub`. */
    groups?: TurnsGrouping;
    /**
     * Anchor `limit` to the END of the turn sequence instead of `offset`. One
     * request then answers "the newest turns AND how many there are", which is
     * what the rail needs when a session opens — probing for the count and
     * asking again for the index would be two round trips for one answer.
     */
    tail?: boolean;
    /**
     * `false` returns each turn's span without its rows. The rail's case: it
     * already holds the displayed window's rows and needs the coordinates.
     */
    rows?: boolean;
    /**
     * `true` adds each turn's `preview` (human line + opening of the reply).
     * Independent of `rows`: a hover over a mark needs thirty SENTENCES, and
     * fetching thirty turns' rows to find them would be the whole transcript.
     */
    previews?: boolean;
    signal?: AbortSignal;
}

/** A friendly error so callers stop special-casing `HTTP 5xx` strings. */
export class TurnsRequestError extends Error {
    readonly status: number;
    constructor(status: number) {
        super(`GET /turns failed with HTTP ${status}`);
        this.name = "TurnsRequestError";
        this.status = status;
    }
}

/**
 * Build the turns URL. Exported because tests pin the query encoding (an
 * `offset` of a live-updated session is the one number that must never be
 * silently dropped — dropping it would return the OLDEST turns instead).
 */
export function turnsUrl(
    agentId: string,
    sessionId: string,
    options: FetchTurnsOptions = {},
): string {
    const params = new URLSearchParams();
    // `0` is meaningful for both parameters (`offset=0` = oldest turn,
    // `limit=0` = totals probe), so they are set by presence, never by truthiness.
    if (options.offset !== undefined) params.set("offset", String(options.offset));
    if (options.limit !== undefined) params.set("limit", String(options.limit));
    if (options.groups) params.set("groups", options.groups);
    // Only the non-default value is sent, so a URL reads as what it asks for.
    if (options.tail) params.set("tail", "true");
    if (options.rows === false) params.set("rows", "false");
    if (options.previews) params.set("previews", "true");
    const query = params.toString();
    return `${getGatewayUrl()}/api/agents/${encodeURIComponent(agentId)}/sessions/${encodeURIComponent(sessionId)}/turns${query ? `?${query}` : ""}`;
}

/** Fetch one turn page. Throws `TurnsRequestError` on a non-2xx answer. */
export async function fetchTurns(
    agentId: string,
    sessionId: string,
    options: FetchTurnsOptions = {},
): Promise<TurnsWireResponse> {
    const resp = await fetch(turnsUrl(agentId, sessionId, options), {
        signal: options.signal,
    });
    if (!resp.ok) throw new TurnsRequestError(resp.status);
    return (await resp.json()) as TurnsWireResponse;
}