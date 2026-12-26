/**
 * Auth-aware `fetch` (ADR-076 §决策 3).
 *
 * The Desktop talks to the Gateway through ~170 raw `fetch` call sites
 * spread across stores and components. Rather than thread an
 * `Authorization` header through every one of them (and risk silently
 * missing one — a missing header is a 401 with no obvious cause), we install a single interceptor on `window.fetch` that:
 *
 *   1. only touches requests aimed at the Gateway (other origins —
 *      LSP relay, the webview's own asset protocol — pass through),
 *   2. skips `/api/auth/*` (login/refresh/logout are public and the
 *      refresh call must never recurse into the 401→refresh path),
 *   3. adds `Authorization: Bearer <access_token>` unless the caller
 *      already set one,
 *   4. on a 401, reports the rejection to the session module and replays
 *      the request with the token it hands back; when there is nothing to
 *      hand back, the session is gone and the original 401 is returned.
 *
 * This is a *consumer*: it takes tokens and reports rejections, it never
 * decides when to rotate — all of that lives in `lib/session/tokens.ts`.
 *
 * ADR-114: the account system is always present, so there is no mode
 * that turns this interceptor off. `acquire()` returns null when no
 * session exists and the request passes through untouched.
 */

import { acquire, reportRejected } from "./session/tokens";
import { getGatewayUrl } from "./config";
import { forgetLocalTicket, loopbackForRequest } from "./localDataPlane";
import { log } from "./logger";

function requestUrl(input: RequestInfo | URL): string {
  if (typeof input === "string") return input;
  if (input instanceof URL) return input.href;
  return input.url;
}

function hasAuthHeader(headers: HeadersInit | undefined): boolean {
  if (!headers) return false;
  if (headers instanceof Headers) return headers.has("Authorization");
  if (Array.isArray(headers)) {
    return headers.some(([k]) => k.toLowerCase() === "authorization");
  }
  return Object.keys(headers).some((k) => k.toLowerCase() === "authorization");
}

function requestHeaders(input: RequestInfo | URL, init?: RequestInit): HeadersInit | undefined {
  if (init?.headers) return init.headers;
  if (input instanceof Request) return input.headers;
  return undefined;
}

/** Rebuild the (input, init) pair with an `Authorization` header attached. */
function withToken(
  input: RequestInfo | URL,
  init: RequestInit | undefined,
  token: string,
): [RequestInfo | URL, RequestInit | undefined] {
  const headers = new Headers(requestHeaders(input, init));
  headers.set("Authorization", `Bearer ${token}`);
  if (input instanceof Request) {
    return [new Request(input, { ...init, headers }), undefined];
  }
  return [input, { ...init, headers }];
}

function targetsGateway(url: string): boolean {
  const base = getGatewayUrl().replace(/\/+$/, "");
  return base.length > 0 && url.startsWith(base);
}

/**
 * Install the interceptor. Returns an uninstall function (used by tests
 * and by nothing else — the app installs it once for its lifetime).
 */
export function installAuthFetchInterceptor(): () => void {
  const original = window.fetch.bind(window);

  window.fetch = async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    const url = requestUrl(input);
    if (
      !targetsGateway(url) ||
      url.includes("/api/auth/") ||
      hasAuthHeader(requestHeaders(input, init))
    ) {
      return original(input, init);
    }

    // Local data plane: this machine's own Node answers directly (see
    // `lib/localDataPlane.ts`). Only reached for the capability families the
    // Gateway-minted ticket grants, and any failure falls through to the
    // Gateway path below, so a Node that is down or a stale ticket costs a
    // round-trip and nothing else.
    if (!(input instanceof Request)) {
      const local = await loopbackForRequest(url, init?.method ?? "GET");
      if (local) {
        const headers = new Headers(requestHeaders(input, init));
        headers.delete("Authorization");
        headers.set("X-ACowork-Local-Ticket", local.ticket);
        try {
          const response = await original(local.url, { ...init, headers });
          // Only a successful answer ends the request here: everything else
          // (a stale ticket, a route the Node does not serve, a Node-side
          // fault) lets the Gateway answer instead. Letting a 404 stand is
          // what turned a namespace mismatch into an empty panel.
          // Re-issuing is safe because `planLoopback` maps reads only
          // (GET/HEAD): the second request cannot repeat a side effect.
          if (response.ok) return response;
          // Refused: expired or narrowed since it was minted. Re-mint next
          // time; this request takes the Gateway path.
          // ponytail: a Node that refuses this family for good (its own
          // allow-list behind the Desktop's) re-mints on every request until
          // it is upgraded. Ceiling accepted — the fix is a matching build,
          // not a per-family circuit breaker here.
          if (response.status === 403) forgetLocalTicket();
          log.debug("[authFetch] loopback said", response.status, "— using the Gateway:", url);
        } catch (err) {
          log.debug("[authFetch] loopback failed, using the Gateway:", url, err);
        }
      }
    }

    // Take a token; never manage one. The session module rotates on its own
    // schedule, so the common case is a cached read.
    const token = await acquire();
    if (!token) return original(input, init);

    // Time to first byte (headers). Paired with the `[slow-request] total=`
    // line from `installSlowRequestObserver`: a slow request named only by the
    // total spent its time in the body transfer, one named here did not.
    // `len` is the response's Content-Length (CORS-safelisted, so readable
    // across origins where the timing entry's `transferSize` is not) — it is
    // what turns "7.8s total" into bytes/s.
    const startedAt = performance.now();
    let response = await original(...withToken(input, init, token));
    const ttfb = performance.now() - startedAt;
    // `?.` because a test double may resolve a bare `{ status }`; the probe
    // must never be the reason a request throws.
    const len = Number(response.headers?.get("content-length") ?? 0);
    if (ttfb >= 800 || len >= 100_000) {
      const path = url.slice(getGatewayUrl().replace(/\/+$/, "").length);
      log.warn(`[slow-request] ttfb=${Math.round(ttfb)}ms len=${len} ${path}`);
    }

    if (response.status === 401) {
      // Report the fact and replay with whatever comes back. Concurrent 401s
      // from one expired token collapse inside the module — only the first
      // actually rotates.
      const fresh = await reportRejected(token);
      if (!fresh || fresh === token) return response;
      log.debug("[authFetch] replayed request after token rotation:", url);
      response = await original(...withToken(input, init, fresh));
    }

    return response;
  };

  return () => {
    window.fetch = original;
  };
}
