/**
 * Unit tests for the local data plane rewrite.
 *
 * Pin the three decisions that keep the loopback path honest:
 *   - which Gateway routes may go local at all: only reads of the Runtime
 *     root-level agent families, and nothing outside the three capability
 *     families (the Node proxies the tail verbatim, so anything else is a 404
 *     or a Gateway-owned route),
 *   - that a request is rewritten only when the Gateway-minted ticket grants
 *     it (capability + agent allow-list + the node this machine actually is),
 *   - that the ticket travels as a header on HTTP and as a query key on a
 *     WebSocket, and is re-minted once it is about to expire.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";

vi.mock("./config", () => ({ getGatewayUrl: () => "http://gw.test" }));
vi.mock("./logger", () => ({
  log: { debug: () => {}, info: () => {}, warn: () => {}, error: () => {} },
}));
vi.mock("./session/tokens", () => ({ acquire: async () => "at" }));

const nodeStatus = vi.fn();
vi.mock("./local-node", () => ({ fetchLocalNodeStatus: () => nodeStatus() }));

import {
  _resetLocalDataPlane,
  forgetLocalTicket,
  loopbackForRequest,
  loopbackSocketUrl,
  planLoopback,
} from "./localDataPlane";

const LOCAL_NODE = "n-local";

function ticket(over: Partial<{ caps: string[]; agents: string[]; expires_at: number }> = {}) {
  return {
    ticket: "v1.sig",
    expires_at: over.expires_at ?? Math.floor(Date.now() / 1000) + 300,
    caps: over.caps ?? ["agents", "shell", "lsp"],
    agents: over.agents ?? ["a1"],
  };
}

let mintCalls = 0;
let minted = ticket();

beforeEach(() => {
  _resetLocalDataPlane();
  mintCalls = 0;
  minted = ticket();
  nodeStatus.mockResolvedValue({ enrolled: true, running: true, node_id: LOCAL_NODE });
  globalThis.fetch = (async () => {
    mintCalls++;
    return { ok: true, status: 200, json: async () => minted } as unknown as Response;
  }) as unknown as typeof fetch;
});

describe("planLoopback", () => {
  it("maps the three local families and nothing else", () => {
    expect(planLoopback("/api/agents/a1/sessions")?.path).toBe("/agents/a1/sessions");
    expect(planLoopback("/api/nodes/n-local/shell")?.path).toBe("/shell");
    expect(planLoopback("/api/nodes/n-local/shell/sessions/s-1")?.path).toBe(
      "/shell/sessions/s-1",
    );
    expect(planLoopback("/api/nodes/n-local/lsp/lsp/rust")?.path).toBe("/relay/lsp/rust");
    expect(planLoopback("/api/agents")).toBeNull();
    expect(planLoopback("/api/agents/a1")).toBeNull();
    expect(planLoopback("/api/nodes/n-local/lsp-admin/servers")).toBeNull();
    expect(planLoopback("/api/fs/browse")).toBeNull();
  });

  it("only maps the Runtime root-level agent families", () => {
    for (const family of ["sessions", "workspaces", "git", "search", "files", "health"]) {
      expect(planLoopback(`/api/agents/a1/${family}`)?.path).toBe(`/agents/a1/${family}`);
      expect(planLoopback(`/api/agents/a1/${family}/deeper`)?.path).toBe(
        `/agents/a1/${family}/deeper`,
      );
    }
    // The Node proxies `<rest>` verbatim to its Runtime, so a tail the Runtime
    // keeps under /agents/{id}/... comes back a 404 (that is what made the
    // Permissions panel and the Builtin Tools panel blank), and a tail the
    // Gateway owns has no counterpart on the Node at all.
    for (const tail of [
      "config",
      "tools",
      "builtin-tools",
      "permissions",
      "cron",
      "memory/stats",
      "debug",
      "avatar-file",
    ]) {
      expect(planLoopback(`/api/agents/a1/${tail}`), tail).toBeNull();
    }
  });

  it("only maps reads — a ticket is minted at can_use, writes need manage", () => {
    expect(planLoopback("/api/agents/a1/sessions", "HEAD")).not.toBeNull();
    for (const method of ["POST", "PUT", "PATCH", "DELETE"]) {
      expect(planLoopback("/api/agents/a1/sessions", method), method).toBeNull();
    }
    // The shell and LSP families are socket channels, not agent writes.
    expect(planLoopback("/api/nodes/n-local/shell", "POST")).not.toBeNull();
  });
});

describe("loopbackForRequest", () => {
  it("rewrites an allowed agent route onto the node's loopback", async () => {
    const local = await loopbackForRequest("http://gw.test/api/agents/a1/sessions?limit=5");
    expect(local?.url).toBe("http://127.0.0.1:19900/agents/a1/sessions?limit=5");
    expect(local?.ticket).toBe("v1.sig");
  });

  it("leaves an agent outside the ticket's allow-list on the Gateway", async () => {
    expect(await loopbackForRequest("http://gw.test/api/agents/a2/sessions")).toBeNull();
  });

  it("leaves another machine's node on the Gateway", async () => {
    expect(await loopbackForRequest("http://gw.test/api/nodes/n-remote/shell")).toBeNull();
    expect(
      (await loopbackForRequest("http://gw.test/api/nodes/n-local/shell?cols=80"))?.url,
    ).toBe("http://127.0.0.1:19900/shell?cols=80");
  });

  it("needs the capability the route belongs to", async () => {
    minted = ticket({ caps: ["agents"] });
    expect(await loopbackForRequest("http://gw.test/api/nodes/n-local/shell")).toBeNull();
    expect(
      await loopbackForRequest("http://gw.test/api/agents/a1/sessions"),
    ).not.toBeNull();
  });

  it("does nothing on a machine with no local node", async () => {
    nodeStatus.mockResolvedValue({ enrolled: false, running: false, node_id: null });
    expect(await loopbackForRequest("http://gw.test/api/agents/a1/sessions")).toBeNull();
  });

  it("does nothing when the Gateway refuses the ticket", async () => {
    globalThis.fetch = (async () =>
      ({ ok: false, status: 403, json: async () => ({}) }) as unknown as Response) as unknown as typeof fetch;
    expect(await loopbackForRequest("http://gw.test/api/agents/a1/sessions")).toBeNull();
  });

  it("mints once and re-mints a ticket that is about to expire", async () => {
    await loopbackForRequest("http://gw.test/api/agents/a1/sessions");
    await loopbackForRequest("http://gw.test/api/agents/a1/sessions");
    expect(mintCalls).toBe(1);

    forgetLocalTicket();
    await loopbackForRequest("http://gw.test/api/agents/a1/sessions");
    expect(mintCalls).toBe(2);

    // Inside the skew window: the ticket is not trusted, so it re-mints.
    _resetLocalDataPlane();
    mintCalls = 0;
    minted = ticket({ expires_at: Math.floor(Date.now() / 1000) + 5 });
    await loopbackForRequest("http://gw.test/api/agents/a1/sessions");
    await loopbackForRequest("http://gw.test/api/agents/a1/sessions");
    expect(mintCalls).toBe(2);
  });
});

describe("loopbackSocketUrl", () => {
  it("carries the ticket as a query key and keeps the rest of the query", async () => {
    const url = await loopbackSocketUrl(
      "ws://gw.test/api/nodes/n-local/lsp/lsp/rust?workspace_root=%2Ftmp&access_token=at",
    );
    expect(url).toBeTruthy();
    const parsed = new URL(url!);
    expect(parsed.host).toBe("127.0.0.1:19900");
    expect(parsed.pathname).toBe("/relay/lsp/rust");
    expect(parsed.searchParams.get("acowork_ticket")).toBe("v1.sig");
    expect(parsed.searchParams.get("workspace_root")).toBe("/tmp");
  });

  it("rewrites the shell socket only for this machine's node", async () => {
    expect(
      await loopbackSocketUrl("ws://gw.test/api/nodes/n-local/shell?cols=80"),
    ).toContain("ws://127.0.0.1:19900/shell?cols=80");
    expect(
      await loopbackSocketUrl("ws://gw.test/api/nodes/n-remote/shell?cols=80"),
    ).toBeNull();
  });
});
