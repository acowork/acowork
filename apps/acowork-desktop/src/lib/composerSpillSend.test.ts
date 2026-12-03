// The write/attach half of the oversize-composer spill: one workspace write,
// one reference on the composer that is on screen, and the fail-open arms that
// keep the human's words when the write cannot happen.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const attachWorkspaceRef = vi.fn();

vi.mock("./addToChat", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./addToChat")>();
  return { ...actual, attachWorkspaceRef: (...args: unknown[]) => attachWorkspaceRef(...args) };
});

vi.mock("./config", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./config")>();
  return { ...actual, getGatewayUrl: () => "http://gw.test" };
});

const CHAT_TARGET = { surface: "chat" as const, chatSessionId: "chat-1" };
const EXEC_TARGET = { surface: "exec" as const, agentId: "agent-1", sessionId: "sess-1" };

function jsonResponse(body: unknown, status = 200): Response {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: () => Promise.resolve(body),
    text: () => Promise.resolve(JSON.stringify(body)),
  } as unknown as Response;
}

let fetchMock: ReturnType<typeof vi.fn>;

beforeEach(() => {
  attachWorkspaceRef.mockReset();
  fetchMock = vi.fn();
  vi.stubGlobal("fetch", fetchMock);
});

afterEach(() => {
  vi.unstubAllGlobals();
});

async function load() {
  return import("./composerSpillSend");
}

describe("writeWorkspaceText", () => {
  it("creates the file with its content and answers the Runtime's absolute path", async () => {
    fetchMock.mockResolvedValue(
      jsonResponse({ created: true, path: ".tmp/x.md", absPath: "E:/ws/.tmp/x.md" }),
    );
    const { writeWorkspaceText } = await load();

    const absPath = await writeWorkspaceText({
      agentId: "agent-1",
      workspaceId: "ws-1",
      relPath: ".tmp/x.md",
      text: "hello",
    });

    expect(absPath).toBe("E:/ws/.tmp/x.md");
    const [url, init] = fetchMock.mock.calls[0] as [string, RequestInit];
    expect(url).toBe(
      "http://gw.test/api/agents/agent-1/workspaces/file?path=.tmp%2Fx.md&workspace_id=ws-1",
    );
    expect(init.method).toBe("POST");
    expect(JSON.parse(String(init.body))).toEqual({ path: ".tmp/x.md", content: "hello" });
  });

  it("omits workspace_id for the agent's own home — the Runtime default", async () => {
    fetchMock.mockResolvedValue(jsonResponse({ created: true, absPath: "E:/home/.tmp/x.md" }));
    const { writeWorkspaceText } = await load();

    await writeWorkspaceText({
      agentId: "agent-1",
      workspaceId: "__agent_home__",
      relPath: ".tmp/x.md",
      text: "hi",
    });

    expect(fetchMock.mock.calls[0][0]).toBe(
      "http://gw.test/api/agents/agent-1/workspaces/file?path=.tmp%2Fx.md",
    );
  });

  it("throws on a refused write", async () => {
    fetchMock.mockResolvedValue(jsonResponse({ error: "already exists" }, 409));
    const { writeWorkspaceText, SpillWriteError } = await load();

    await expect(
      writeWorkspaceText({
        agentId: "agent-1",
        workspaceId: "ws-1",
        relPath: ".tmp/x.md",
        text: "hi",
      }),
    ).rejects.toBeInstanceOf(SpillWriteError);
  });

  it("throws when the answer carries no path — a reference that opens nothing is worse than none", async () => {
    fetchMock.mockResolvedValue(jsonResponse({ created: true }));
    const { writeWorkspaceText } = await load();

    await expect(
      writeWorkspaceText({
        agentId: "agent-1",
        workspaceId: "ws-1",
        relPath: ".tmp/x.md",
        text: "hi",
      }),
    ).rejects.toThrow(/absPath/);
  });
});

describe("spillComposerTextIfOversize", () => {
  const big = "log line\n".repeat(400); // 3.6 KB, well past the threshold

  it("leaves an ordinary message alone — no request, no reference", async () => {
    const { spillComposerTextIfOversize } = await load();

    const out = await spillComposerTextIfOversize({
      agentId: "agent-1",
      workspaceId: "ws-1",
      target: CHAT_TARGET,
      text: "跑一下测试",
    });

    expect(out).toEqual({ text: "跑一下测试", relPath: null, bytes: 0, toast: null });
    expect(fetchMock).not.toHaveBeenCalled();
    expect(attachWorkspaceRef).not.toHaveBeenCalled();
  });

  it("writes an oversize message to .tmp and attaches it as an Add to Chat reference", async () => {
    fetchMock.mockResolvedValue(
      jsonResponse({ created: true, absPath: "E:/ws/.tmp/chat-input.md" }),
    );
    const { spillComposerTextIfOversize } = await load();

    const out = await spillComposerTextIfOversize({
      agentId: "agent-1",
      workspaceId: "ws-1",
      target: CHAT_TARGET,
      text: big,
    });

    // The turn no longer carries the wall of text — it carries the pointer.
    expect(out.text).not.toContain("log line");
    expect(out.relPath).toMatch(/^\.tmp\/chat-input-.+\.md$/);
    expect(out.text).toContain(out.relPath!);
    expect(out.bytes).toBe(big.length);
    expect(out.toast).toContain(out.relPath!);

    // ... and the file reference landed on the composer that is on screen.
    expect(attachWorkspaceRef).toHaveBeenCalledTimes(1);
    const [target, ref] = attachWorkspaceRef.mock.calls[0] as [
      unknown,
      { type: string; absPath: string; name: string },
    ];
    expect(target).toEqual(CHAT_TARGET);
    expect(ref.type).toBe("file");
    expect(ref.absPath).toBe("E:/ws/.tmp/chat-input.md");
    expect(ref.name).toBe(out.relPath!.split("/").pop());
  });

  it("attaches to the execution composer when that is the one on screen", async () => {
    fetchMock.mockResolvedValue(jsonResponse({ created: true, absPath: "E:/ws/a.md" }));
    const { spillComposerTextIfOversize } = await load();

    await spillComposerTextIfOversize({
      agentId: "agent-1",
      workspaceId: "ws-1",
      target: EXEC_TARGET,
      text: big,
    });

    expect(attachWorkspaceRef.mock.calls[0][0]).toEqual(EXEC_TARGET);
  });

  it("fails open: a refused write sends the text exactly as typed", async () => {
    fetchMock.mockResolvedValue(jsonResponse({ error: "nope" }, 500));
    const { spillComposerTextIfOversize } = await load();

    const out = await spillComposerTextIfOversize({
      agentId: "agent-1",
      workspaceId: "ws-1",
      target: CHAT_TARGET,
      text: big,
    });

    expect(out.text).toBe(big);
    expect(out.relPath).toBeNull();
    expect(attachWorkspaceRef).not.toHaveBeenCalled();
  });

  it("does not spill when no composer can take a reference", async () => {
    const { spillComposerTextIfOversize } = await load();

    const out = await spillComposerTextIfOversize({
      agentId: "agent-1",
      workspaceId: "ws-1",
      target: null,
      text: big,
    });

    expect(out.text).toBe(big);
    expect(fetchMock).not.toHaveBeenCalled();
  });
});