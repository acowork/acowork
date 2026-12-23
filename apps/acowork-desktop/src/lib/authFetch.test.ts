/**
 * Unit tests for the auth-aware fetch interceptor (ADR-076 §决策 3).
 *
 * The interceptor is the single place every Gateway request gets its
 * bearer token and its 401→refresh→replay ladder, so a regression here
 * silently breaks the whole Desktop. Pin the four
 * behaviours: skip non-Gateway origins, skip `/api/auth/*`, attach the
 * token, and replay once after a successful refresh — plus the loopback
 * rule: only a successful local answer ends the request there.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";

vi.mock("./config", () => ({ getGatewayUrl: () => "http://gw.test" }));
vi.mock("./logger", () => ({
  log: { debug: () => {}, info: () => {}, warn: () => {}, error: () => {} },
}));

// The local data plane is driven per-case: by default this machine has no
// node, so every request stays on the Gateway exactly as before.
const loopbackForRequest = vi.fn();
const forgetLocalTicket = vi.fn();
vi.mock("./localDataPlane", () => ({
  loopbackForRequest: (...args: unknown[]) => loopbackForRequest(...args),
  forgetLocalTicket: (...args: unknown[]) => forgetLocalTicket(...args),
}));

import { installAuthFetchInterceptor } from "./authFetch";
import { useAuthStore } from "../stores/authStore";
import { adopt, clear, __resetForTests } from "./session/tokens";
import { installTokenTransport } from "./session/wiring";

function response(status = 200): Response {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => ({}),
  } as unknown as Response;
}

let original: typeof fetch;
let uninstall: () => void;

beforeEach(() => {
  loopbackForRequest.mockReset();
  loopbackForRequest.mockResolvedValue(null);
  forgetLocalTicket.mockReset();
  original = globalThis.fetch;
  // The 401→refresh→replay case drives a real rotation, which needs the
  // module's transport. It is wired explicitly now (not as an authStore
  // module side effect), so install it here.
  installTokenTransport();
  uninstall = installAuthFetchInterceptor();
  useAuthStore.setState({ accountState: "ready", status: "logged_in" });
  // The interceptor takes tokens from the session module, so that is where
  // a test puts one. `at` is not a JWT, which keeps the scheduled rotation
  // out of these cases — they are about the request path, not the timer.
  __resetForTests();
  adopt({ access_token: "at", refresh_token: "rt" });
});

afterEach(() => {
  uninstall();
  __resetForTests();
  globalThis.fetch = original;
});

function authHeaderOf(init?: RequestInit): string | undefined {
  return init?.headers instanceof Headers
    ? (init.headers.get("Authorization") ?? undefined)
    : undefined;
}

describe("installAuthFetchInterceptor", () => {
  it("attaches the bearer token to Gateway requests", async () => {
    const spy = vi.fn(async () => response(200));
    globalThis.fetch = spy as unknown as typeof fetch;
    uninstall = installAuthFetchInterceptor();

    await window.fetch("http://gw.test/api/agents");

    expect(authHeaderOf((spy.mock.calls[0][1] as RequestInit) ?? undefined)).toBe("Bearer at");
  });

  it("leaves non-Gateway origins untouched", async () => {
    const spy = vi.fn(async () => response(200));
    globalThis.fetch = spy as unknown as typeof fetch;
    uninstall = installAuthFetchInterceptor();

    await window.fetch("http://127.0.0.1:9999/lsp");

    expect(spy.mock.calls[0][1]).toBeUndefined();
  });

  it("does not touch the auth routes", async () => {
    const spy = vi.fn(async () => response(200));
    globalThis.fetch = spy as unknown as typeof fetch;
    uninstall = installAuthFetchInterceptor();

    await window.fetch("http://gw.test/api/auth/login");

    expect(spy.mock.calls[0][1]).toBeUndefined();
  });

  it("refreshes and replays the request once on a 401", async () => {
    let call = 0;
    const spy = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url.includes("/api/auth/refresh")) {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            access_token: "at-new",
            refresh_token: "rt-new",
            token_type: "Bearer",
            expires_in: 900,
          }),
        } as unknown as Response;
      }
      call += 1;
      return call === 1 ? response(401) : response(200);
    });
    globalThis.fetch = spy as unknown as typeof fetch;
    uninstall = installAuthFetchInterceptor();

    const res = await window.fetch("http://gw.test/api/agents");

    expect(res.status).toBe(200);
    expect(call).toBe(2);
    // The replay carries the rotated token.
    const replayInit = spy.mock.calls.at(-1)?.[1] as RequestInit;
    expect(authHeaderOf(replayInit)).toBe("Bearer at-new");
  });

  it("falls back to the Gateway when the Node does not answer the route", async () => {
    // The Node answers 404 for a route its proxy does not map (a tail the
    // Runtime keeps under /agents/{id}/...): the Gateway is the authority and
    // only it can answer, so the loopback response must not stand.
    loopbackForRequest.mockResolvedValue({
      url: "http://127.0.0.1:19900/agents/a1/config",
      ticket: "v1.sig",
    });
    const spy = vi.fn(async (input: RequestInfo | URL) => {
      const url = typeof input === "string" ? input : input.toString();
      return url.startsWith("http://127.0.0.1:19900") ? response(404) : response(200);
    });
    globalThis.fetch = spy as unknown as typeof fetch;
    uninstall = installAuthFetchInterceptor();

    const res = await window.fetch("http://gw.test/api/agents/a1/config");

    expect(res.status).toBe(200);
    expect(spy.mock.calls.map((c) => String(c[0]))).toEqual([
      "http://127.0.0.1:19900/agents/a1/config",
      "http://gw.test/api/agents/a1/config",
    ]);
    expect(authHeaderOf(spy.mock.calls[1][1] as RequestInit)).toBe("Bearer at");
    // A 404 is not a ticket problem — the cache survives it.
    expect(forgetLocalTicket).not.toHaveBeenCalled();
  });

  it("drops the cached ticket when the Node refuses it", async () => {
    loopbackForRequest.mockResolvedValue({
      url: "http://127.0.0.1:19900/agents/a1/sessions",
      ticket: "v1.expired",
    });
    const spy = vi.fn(async (input: RequestInfo | URL) => {
      const url = typeof input === "string" ? input : input.toString();
      return url.startsWith("http://127.0.0.1:19900") ? response(403) : response(200);
    });
    globalThis.fetch = spy as unknown as typeof fetch;
    uninstall = installAuthFetchInterceptor();

    const res = await window.fetch("http://gw.test/api/agents/a1/sessions");

    expect(res.status).toBe(200);
    expect(forgetLocalTicket).toHaveBeenCalled();
  });

  it("does not attach a token when there is none", async () => {
    clear();
    const spy = vi.fn(async () => response(200));
    globalThis.fetch = spy as unknown as typeof fetch;
    uninstall = installAuthFetchInterceptor();

    await window.fetch("http://gw.test/api/agents");

    expect(spy.mock.calls[0][1]).toBeUndefined();
  });
});
