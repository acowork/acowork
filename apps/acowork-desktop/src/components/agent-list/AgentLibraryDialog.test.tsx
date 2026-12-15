/**
 * Agent library dialog (PRD docs/prd/zh/prd-agent-hub-install-dialog.md).
 *
 * Pinned behaviours:
 *   - REQ-021 / D9: opens on the LOCAL tab (the machine's file library) and
 *     renders it from a single local command; the Hub catalog is warmed in the
 *     background and never awaited (REQ-022).
 *   - REQ-023..030: one row per `.bot` file, fields from the manifest, a
 *     broken file only breaks its own row, two versions stay two rows.
 *   - REQ-025 / A5: the trailing "+ add agent file" row keeps the v0.1
 *     pick-and-install path and does NOT copy the file into the library.
 *   - REQ-026 / REQ-027: the row primary button is `ensure`; the row menu is
 *     the non-idempotent `/install`.
 *   - REQ-004: one card per catalog entry.
 *   - D2 / F8 / Plan A: the primary button is `ensure` only while the target
 *     node holds no instance of the package; once it does, the click lands
 *     another instance (`ensure: false`). The instance it names is what gets
 *     selected — never the package id (ADR-073).
 *   - REQ-007: a high-risk entry is NOT installed on the first click — the
 *     confirmation has to be accepted first.
 *   - REQ-006 / D2: the card menu is the non-idempotent path (`ensure: false`),
 *     which is how a legal second instance gets created.
 *   - REQ-009: remote mode with nothing online cannot install, and says why.
 *   - REQ-012: a failed catalog read shows a retry, and the Local tab still
 *     works (the Hub being down must not lock the user out of installing).
 *   - REQ-011: a dropped file that is not `.bot` is refused client-side.
 *   - REQ-020: the window-level drop channel is handed back when the dialog
 *     goes away, otherwise the chat would stop receiving attachments.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

const h = vi.hoisted(() => ({
  invoke: vi.fn(),
  listen: vi.fn(),
  open: vi.fn(),
  addToast: vi.fn(),
  agent: {
    nodes: [] as unknown[],
    agents: {} as Record<string, unknown>,
    fetchAgents: vi.fn(async () => {}),
    fetchNodes: vi.fn(async () => {}),
    selectAgent: vi.fn(),
    installAgent: vi.fn(async () => "inst-local" as string | null),
  },
  settingsReads: 0 as number,
  dropHandler: null as ((event: { payload: string[] }) => void) | null,
}));

// Key echoes: assertions then pin the hook, not one language's wording.
vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: h.invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: h.listen }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: h.open }));

vi.mock("../../stores/agentStore", () => {
  const store = (selector: (state: typeof h.agent) => unknown) => selector(h.agent) as unknown;
  (store as { getState?: unknown }).getState = () => h.agent;
  return { useAgentStore: store };
});

// Architecture guard: the dialog must not read Gateway mode. Returning
// "remote" makes any re-introduced mode branch visibly change behaviour,
// and settingsReads lets a test assert the store was never consulted.
vi.mock("../../stores/settingsStore", () => ({
  useSettingsStore: (selector: (state: { gatewayMode: string }) => unknown) => {
    h.settingsReads++;
    return selector({ gatewayMode: "remote" });
  },
}));

vi.mock("../common/ToastProvider", () => ({
  useToast: () => ({ addToast: h.addToast }),
  showToast: vi.fn(),
}));

// Keep suggested_host as-is in unit tests (no real LAN probe).
vi.mock("../../lib/pairing", () => ({
  resolvePairingBaseUrl: vi.fn(async () => {
    throw new Error("no-lan-in-test");
  }),
}));

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { AgentLibraryDialog } from "./AgentLibraryDialog";
import { resetHubIndexCache } from "../../lib/agentHub";
import { isFileDropClaimed } from "../../lib/fileDropClaim";
import { pickDeterministicBuiltinIconId } from "../../lib/avatar";
import { BUILTIN_ICONS } from "../../lib/builtinIcons";

const SAFE_AGENT = {
  agent_id: "com.acowork.safe",
  version: "1.0.0",
  name: "safe-agent",
  display_name: "Safe Agent",
  role: "Assistant",
  description: "Nothing risky",
  labels: ["ops"],
  capabilities: [],
  skills: [],
  avatar: null,
  permissions: ["Read"],
  high_risk_permissions: [],
  package: { file: "downloads/com.acowork.safe.bot", size_bytes: 2048, sha256: "aa" },
  signature: { status: "official-channel" },
  deprecated: null,
};

const RISKY_AGENT = {
  ...SAFE_AGENT,
  agent_id: "com.acowork.risky",
  display_name: "Risky Agent",
  permissions: ["Read", "Shell"],
  high_risk_permissions: ["Shell"],
};

const ONLINE_NODE = {
  node_id: "n1",
  online: true,
  capabilities: [],
  node_name: "Workstation",
  can_manage: true,
};

/** A row as `list_local_agent_packages` returns it (manifest-derived). */
const LOCAL_AVATAR = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUg==";

const LOCAL_ROW = {
  file_name: "com.acowork.demo-1.0.0.bot",
  path: "C:\lib\com.acowork.demo-1.0.0.bot",
  agent_id: "com.acowork.demo",
  name: "Demo",
  version: "1.0.0",
  description: "A demo agent",
  size_bytes: 4096,
  role: "Demo Manager",
  labels: ["demo", "testing"],
  capabilities: ["demo_run"],
  skills: ["demo-skill", "demo-extra"],
  avatar: { kind: "packaged", data_url: LOCAL_AVATAR },
  permissions: ["network", "filesystem:read"],
  error: null,
};

const LOCAL_ROW_V2 = { ...LOCAL_ROW, file_name: "com.acowork.demo-1.1.0.bot", path: "C:\lib\com.acowork.demo-1.1.0.bot", version: "1.1.0" };

const LOCAL_ROW_BROKEN = {
  file_name: "broken.bot",
  path: "C:\lib\broken.bot",
  agent_id: null,
  name: null,
  version: null,
  description: null,
  size_bytes: 9,
  role: null,
  labels: [],
  capabilities: [],
  skills: [],
  avatar: null,
  permissions: [],
  error: "Not a valid .bot package (ZIP): invalid Zip archive",
};

/** One installed instance as `agentStore.agents` holds it (meta-only). */
function installedEntry(
  agentId: string,
  instanceId: string,
  nodeId: string,
  version = "1.0.0",
) {
  return { [instanceId]: { meta: { instance_id: instanceId, agent_id: agentId, node_id: nodeId, version } } };
}

function mockCatalog(agents: unknown[]) {
  h.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === "fetch_hub_index") {
      return { schema_version: 2, base_url: "https://hub.acowork.ai", agents };
    }
    if (command === "install_from_hub") {
      return { agent_id: args?.agentId, instance_id: "inst-1", already_present: false };
    }
    if (command === "inspect_local_package") {
      return { file_name: "picked.bot", size_bytes: 4096, agent_id: "com.acowork.local" };
    }
    if (command === "list_local_agent_packages") return { rows: [], warning: null };
    if (command === "ensure_local_agent") {
      return { agent_id: "com.acowork.demo", instance_id: "inst-ensured", already_present: false };
    }
    if (command === "install_agent") return { ok: true };
    if (command === "create_local_node") return { pid: 42 };
    // ADR-113: the remote guide builds a REAL command from this Gateway's
    // MQTT port and a freshly minted enrollment token.
    if (command === "build_remote_node_command") {
      return {
        mqtt_port: 1883,
        http_port: 19876,
        token: "tok-remote-113",
        token_ttl_seconds: 3600,
        suggested_host: "10.0.0.5",
      };
    }
    throw new Error(`unexpected command: ${command}`);
  });
}

function renderOpen(props: { initialNodeId?: string; onClose?: () => void } = {}) {
  const closed: string[] = [];
  render(
    <AgentLibraryDialog
      open
      initialNodeId={props.initialNodeId}
      onClose={props.onClose ?? (() => closed.push("closed"))}
    />,
  );
  return closed;
}

/**
 * Open the dialog and switch to the Hub catalog tab. Only the Hub tests need
 * this: the dialog opens on Local (REQ-021), so every assertion about cards has
 * to get there first.
 */
async function renderLibraryTab(props: { initialNodeId?: string; onClose?: () => void } = {}) {
  const closed = renderOpen(props);
  fireEvent.click(await screen.findByRole("tab", { name: "agentHub.tabLibrary" }));
  return closed;
}

beforeEach(() => {
  cleanup();
  vi.clearAllMocks();
  resetHubIndexCache();
  // Installs need an explicit target. Give every test a usable node by
  // default; the no-node cases clear it explicitly.
  h.agent.nodes = [ONLINE_NODE];
  h.agent.agents = {};
  h.agent.installAgent = vi.fn(async () => "inst-local" as string | null);
  h.agent.fetchNodes = vi.fn(async () => {});
  h.settingsReads = 0;
  h.dropHandler = null;
  h.listen.mockImplementation(async (_event: string, handler: (e: { payload: string[] }) => void) => {
    h.dropHandler = handler;
    return () => {};
  });
  h.open.mockResolvedValue(null);
  mockCatalog([SAFE_AGENT, RISKY_AGENT]);
});

describe("tabs", () => {
  // REQ-021: the default tab must not depend on a network round-trip.
  it("opens on the Local tab and warms the catalog in the background", async () => {
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "list_local_agent_packages") return { rows: [LOCAL_ROW], warning: null };
      if (command === "fetch_hub_index") {
        return { schema_version: 2, base_url: "https://hub.acowork.ai", agents: [SAFE_AGENT] };
      }
      throw new Error(`unexpected command: ${command}`);
    });
    renderOpen();

    expect((await screen.findByRole("tab", { name: "agentHub.tabLocal" })).getAttribute("aria-selected")).toBe(
      "true",
    );
    // The list is rendered from the local command alone…
    expect(await screen.findByText("Demo")).toBeDefined();
    // …and the Hub warm-up was fired anyway (REQ-022), without blocking it.
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("fetch_hub_index"));
  });

  it("switches to the Library tab and renders one card per entry", async () => {
    await renderLibraryTab();
    fireEvent.click(await screen.findByRole("tab", { name: "agentHub.tabLibrary" }));
    await screen.findByText("Safe Agent");
    await screen.findByText("Risky Agent");
  });
});

// The dialog follows the platform footer-button-bar convention: the Library
// tab needs an explicit dismiss button bottom-right (the Local tab already
// has Cancel). The header `×` shares the `common.close` name, so the footer
// button is pinned by its own class.
describe("footer close button", () => {
  function footerClose(): HTMLElement {
    return screen.getAllByRole("button", { name: "common.close" }).at(-1)!;
  }

  it("sits in the Library tab footer and closes the dialog", async () => {
    const closed = await renderLibraryTab();
    await screen.findByText("Safe Agent");

    const button = footerClose();
    expect(button.closest('[class*="border-t"]')).not.toBeNull();
    fireEvent.click(button);
    expect(closed).toContain("closed");
  });

  it("is disabled while an install is in flight", async () => {
    let release: () => void = () => {};
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "fetch_hub_index") {
        return { schema_version: 2, base_url: "https://hub.acowork.ai", agents: [SAFE_AGENT] };
      }
      return new Promise((resolve) => {
        release = () => resolve({ agent_id: "com.acowork.safe", instance_id: "inst-1", already_present: false });
      });
    });
    await renderLibraryTab();
    fireEvent.click(await screen.findByRole("button", { name: "agentHub.install" }));
    await waitFor(() => expect(footerClose().hasAttribute("disabled")).toBe(true));
    release();
  });
});

describe("hub install", () => {
  it("sends the primary button as an idempotent ensure and selects the acked instance", async () => {
    await renderLibraryTab();
    const cards = await screen.findAllByRole("button", { name: "agentHub.install" });
    fireEvent.click(cards[0]);

    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("install_from_hub", expect.anything()));
    const [, args] = h.invoke.mock.calls.find(([command]) => command === "install_from_hub")!;
    expect(args).toMatchObject({ ensure: true, agentId: "com.acowork.safe" });
    await waitFor(() => expect(h.agent.selectAgent).toHaveBeenCalledWith("inst-1"));
    expect(h.addToast).toHaveBeenCalledWith(expect.objectContaining({ type: "success" }));
  });

  it("reports an already-present package as info rather than a new install", async () => {
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "fetch_hub_index") {
        return { schema_version: 2, base_url: "https://hub.acowork.ai", agents: [SAFE_AGENT] };
      }
      return { agent_id: "com.acowork.safe", instance_id: "inst-existing", already_present: true };
    });
    await renderLibraryTab();
    fireEvent.click(await screen.findByRole("button", { name: "agentHub.install" }));

    await waitFor(() => expect(h.addToast).toHaveBeenCalledWith(expect.objectContaining({ type: "info" })));
    expect(h.agent.selectAgent).toHaveBeenCalledWith("inst-existing");
  });

  it("does not submit a high-risk package until the confirmation is accepted", async () => {
    h.agent.nodes = [ONLINE_NODE];
    await renderLibraryTab();
    await screen.findByText("Safe Agent");

    // The risky card is the second one.
    const installButtons = await screen.findAllByRole("button", { name: "agentHub.install" });
    fireEvent.click(installButtons[1]);

    // Confirmation asked for, nothing sent.
    expect(await screen.findByRole("alertdialog")).toBeDefined();
    expect(h.invoke).not.toHaveBeenCalledWith("install_from_hub", expect.anything());

    fireEvent.click(screen.getByRole("button", { name: "agentHub.highRiskConfirm" }));
    await waitFor(() =>
      expect(h.invoke).toHaveBeenCalledWith(
        "install_from_hub",
        expect.objectContaining({ agentId: "com.acowork.risky" }),
      ),
    );
  });

  // An install is not the end of the dialog: the user who opens it may install
  // several agents in one visit, so a success must not dismiss the surface —
  // the toast is the feedback, the footer `×` / Esc is the only dismiss.
  it("keeps the dialog open on success", async () => {
    const closed = await renderLibraryTab();
    const buttons = await screen.findAllByRole("button", { name: "agentHub.install" });
    fireEvent.click(buttons[0]);
    await waitFor(() => expect(h.addToast).toHaveBeenCalledWith(expect.objectContaining({ type: "success" })));
    expect(closed).not.toContain("closed");
    // Still on screen — `getByRole` throws when it is gone.
    expect(screen.getByRole("dialog")).toBeTruthy();
  });

  // REQ-006 / D2: with an instance already on the node the 安装 button means
  // "one more", and it has to say so — a regression to `ensure: true` would
  // silently remove that capability.
  it("sends the second-instance install as a non-idempotent install", async () => {
    h.agent.agents = installedEntry("com.acowork.safe", "inst-old", "n1");
    await renderLibraryTab({ initialNodeId: "n1" });

    fireEvent.click(await screen.findByRole("button", { name: "agentHub.installAnother" }));

    await waitFor(() =>
      expect(h.invoke).toHaveBeenCalledWith(
        "install_from_hub",
        expect.objectContaining({ agentId: "com.acowork.safe", ensure: false }),
      ),
    );
  });

  // REQ-014 serializes installs; it must not paint every card as busy. The
  // in-flight label belongs to the button that was pressed, and the siblings
  // stay readable as "Install" while disabled.
  it("marks only the pressed card as installing while the request is in flight", async () => {
    let release: (value: unknown) => void = () => {};
    const pending = new Promise((resolve) => {
      release = resolve;
    });
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "fetch_hub_index") {
        return { schema_version: 2, base_url: "https://hub.acowork.ai", agents: [SAFE_AGENT, RISKY_AGENT] };
      }
      return await pending;
    });
    await renderLibraryTab();
    const buttons = await screen.findAllByRole("button", { name: "agentHub.install" });
    fireEvent.click(buttons[0]);

    const inFlight = await screen.findByRole("button", { name: "agentHub.installing" });
    expect(inFlight.hasAttribute("disabled")).toBe(true);
    const waiting = screen.getAllByRole("button", { name: "agentHub.install" });
    expect(waiting).toHaveLength(1);
    expect(waiting[0].hasAttribute("disabled")).toBe(true);

    release({ agent_id: "com.acowork.safe", instance_id: "inst-1", already_present: false });
    await waitFor(() => expect(h.agent.selectAgent).toHaveBeenCalledWith("inst-1"));
  });

  // REQ-007 across sessions: the confirmation has no focus trap, so the dialog
  // can be closed underneath it. Reopening must not resurrect a pending
  // confirmation that would then install against the NEW target node.
  it("does not carry a pending confirmation into the next opening", async () => {
    h.agent.nodes = [ONLINE_NODE];
    const { rerender } = render(<AgentLibraryDialog open initialNodeId="n1" onClose={() => {}} />);
    // The dialog opens on Local (REQ-021); the cards live behind the other tab.
    fireEvent.click(await screen.findByRole("tab", { name: "agentHub.tabLibrary" }));
    await screen.findByText("Safe Agent");
    const buttons = await screen.findAllByRole("button", { name: "agentHub.install" });
    fireEvent.click(buttons[1]);
    expect(await screen.findByRole("alertdialog")).toBeDefined();

    rerender(<AgentLibraryDialog open={false} initialNodeId="n1" onClose={() => {}} />);
    rerender(<AgentLibraryDialog open initialNodeId="n1" onClose={() => {}} />);

    fireEvent.click(await screen.findByRole("tab", { name: "agentHub.tabLibrary" }));
    await screen.findByText("Safe Agent");
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });
});

// Plan A routing: an already-installed package must not dead-end the primary
// button. The moment the target node holds one instance, the click lands
// another (ADR-073 multi-instance is legal) — and the button says so.
describe("multi-instance routing", () => {
  it("sends ensure:false and relabels the button when the node already holds an instance", async () => {
    h.agent.nodes = [ONLINE_NODE];
    h.agent.agents = installedEntry("com.acowork.safe", "inst-old", "n1");
    await renderLibraryTab({ initialNodeId: "n1" });

    const again = await screen.findByRole("button", { name: "agentHub.installAnother" });
    fireEvent.click(again);

    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("install_from_hub", expect.anything()));
    const [, args] = h.invoke.mock.calls.find(([command]) => command === "install_from_hub")!;
    expect(args).toMatchObject({ agentId: "com.acowork.safe", ensure: false });
    // The other package has no instance on n1 — its button stays the plain
    // idempotent install.
    expect(screen.getAllByRole("button", { name: "agentHub.install" }).length).toBe(1);
  });

  it("never treats the \"local\" anchor as a target when no node is available", async () => {
    h.agent.nodes = [];
    h.agent.agents = installedEntry("com.acowork.safe", "inst-old", "local");
    await renderLibraryTab();

    // No target → no instance counting against a magic anchor, and no
    // install may be submitted. The recovery banner is the only action.
    expect(screen.queryByRole("button", { name: "agentHub.installAnother" })).toBeNull();
    for (const button of await screen.findAllByRole("button", { name: "agentHub.install" })) {
      expect(button.hasAttribute("disabled")).toBe(true);
    }
    expect(h.invoke).not.toHaveBeenCalledWith("install_from_hub", expect.anything());
  });

  // REQ-005: clicking the primary button twice must not create two
  // instances. The dialog now stays open after a success, so the second
  // click happens on the SAME button — which must still be the idempotent
  // `ensure`, not the "install another" the instance count would imply.
  it("keeps the primary button idempotent after this visit installed the package", async () => {
    // The store grows the instance the ack named, as the real store does.
    h.agent.fetchAgents = vi.fn(async () => {
      h.agent.agents = { "inst-1": { meta: { agent_id: "com.acowork.safe", node_id: "n1" } } };
    });
    await renderLibraryTab({ initialNodeId: "n1" });

    const first = (await screen.findAllByRole("button", { name: "agentHub.install" }))[0];
    fireEvent.click(first);
    await waitFor(() => expect(h.addToast).toHaveBeenCalledWith(expect.objectContaining({ type: "success" })));

    // The instance count rose — but the button did not become "install
    // another", and it is still there to be clicked.
    expect(screen.queryByRole("button", { name: "agentHub.installAnother" })).toBeNull();
    const again = (await screen.findAllByRole("button", { name: "agentHub.install" }))[0];
    fireEvent.click(again);

    // The second click is still `ensure`: no second instance.
    await waitFor(() => {
      const calls = h.invoke.mock.calls.filter(([command]) => command === "install_from_hub");
      expect(calls.length).toBe(2);
      expect(calls[1][1]).toMatchObject({ agentId: "com.acowork.safe", ensure: true });
    });
  });
});

// REQ-035–038: a package whose catalog/file version is NEWER than what the
// target node runs offers 升级 beside 安装. `/ensure` cannot stand in for it —
// it answers presence by package id, so the newer package would be a no-op.
describe("upgrade routing (REQ-035–038)", () => {
  it("offers 升级 beside 安装 and upgrades only the outdated instance", async () => {
    h.agent.agents = {
      ...installedEntry("com.acowork.safe", "inst-old", "n1", "0.9.0"),
      ...installedEntry("com.acowork.safe", "inst-current", "n1", "1.0.0"),
    };
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "fetch_hub_index") {
        return { schema_version: 2, base_url: "https://hub.acowork.ai", agents: [SAFE_AGENT] };
      }
      if (command === "upgrade_from_hub") {
        return {
          instance_id: "inst-old",
          from_version: "0.9.0",
          to_version: "1.0.0",
          restarted: false,
        };
      }
      throw new Error(`unexpected command: ${command}`);
    });
    await renderLibraryTab({ initialNodeId: "n1" });

    // Both actions are on screen — an upgrade replaces, an install adds.
    fireEvent.click(await screen.findByRole("button", { name: "agentHub.upgrade" }));
    expect(screen.getByRole("button", { name: "agentHub.installAnother" })).toBeDefined();

    await waitFor(() =>
      expect(h.invoke).toHaveBeenCalledWith(
        "upgrade_from_hub",
        expect.objectContaining({
          agentId: "com.acowork.safe",
          // From the catalog fixture, not a literal: a hard-coded filename
          // here drifts the moment the fixture's package name changes, and the
          // button's whole job is to hand the catalog's file through untouched.
          packageFile: SAFE_AGENT.package.file,
          instanceId: "inst-old",
        }),
      ),
    );
    // The current instance is not touched: one call, naming the old one.
    const upgrades = h.invoke.mock.calls.filter(([command]) => command === "upgrade_from_hub");
    expect(upgrades).toHaveLength(1);
    expect(h.addToast).toHaveBeenCalledWith(expect.objectContaining({ type: "success" }));
    // Never the idempotent install path — that is the no-op being fixed.
    expect(h.invoke).not.toHaveBeenCalledWith("install_from_hub", expect.anything());
  });

  it("does not offer 升级 when every instance is already current", async () => {
    h.agent.agents = installedEntry("com.acowork.safe", "inst-current", "n1", "1.0.0");
    await renderLibraryTab({ initialNodeId: "n1" });

    await screen.findByRole("button", { name: "agentHub.installAnother" });
    expect(screen.queryByRole("button", { name: "agentHub.upgrade" })).toBeNull();
  });

  it("upgrades a library file onto the older instance on the node", async () => {
    h.agent.agents = installedEntry("com.acowork.demo", "inst-old", "n1", "1.0.0");
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "fetch_hub_index") throw new Error("offline");
      if (command === "list_local_agent_packages") return { rows: [LOCAL_ROW_V2], warning: null };
      if (command === "upgrade_local_agent") {
        return {
          instance_id: "inst-old",
          from_version: "1.0.0",
          to_version: "1.1.0",
          restarted: true,
        };
      }
      throw new Error(`unexpected command: ${command}`);
    });
    renderOpen();

    fireEvent.click(await screen.findByRole("button", { name: "agentHub.upgrade" }));

    await waitFor(() =>
      expect(h.invoke).toHaveBeenCalledWith(
        "upgrade_local_agent",
        expect.objectContaining({ packagePath: LOCAL_ROW_V2.path, instanceId: "inst-old" }),
      ),
    );
    expect(h.addToast).toHaveBeenCalledWith(
      expect.objectContaining({ message: "agentHub.upgraded" }),
    );
  });
});

describe("install target (REQ-008 / REQ-009)", () => {
  it("blocks every install and offers both recovery paths when no node is available", async () => {
    h.agent.nodes = [];
    await renderLibraryTab();
    expect(await screen.findByText("agentHub.noAvailableNode")).toBeDefined();
    expect(screen.getByRole("button", { name: "agentHub.startLocalNode" })).toBeDefined();
    expect(screen.getByRole("button", { name: "agentHub.remoteNodeGuide" })).toBeDefined();
    for (const button of await screen.findAllByRole("button", { name: "agentHub.install" })) {
      expect(button.hasAttribute("disabled")).toBe(true);
    }
    fireEvent.click(screen.getAllByRole("button", { name: "agentHub.install" })[0]);
    expect(h.invoke).not.toHaveBeenCalledWith("install_from_hub", expect.anything());
  });

  it("never reads Gateway mode to decide whether a node is available", async () => {
    h.agent.nodes = [];
    await renderLibraryTab();
    expect(await screen.findByText("agentHub.noAvailableNode")).toBeDefined();
    expect(screen.getByRole("button", { name: "agentHub.startLocalNode" })).toBeDefined();
    expect(screen.getByRole("button", { name: "agentHub.remoteNodeGuide" })).toBeDefined();
    expect(h.settingsReads).toBe(0);
  });

  it("starts a local node on request without waiting for it or chaining an install", async () => {
    h.agent.nodes = [];
    await renderLibraryTab();
    fireEvent.click(await screen.findByRole("button", { name: "agentHub.startLocalNode" }));
    await waitFor(() => {
      expect(h.invoke).toHaveBeenCalledWith("create_local_node");
      expect(h.agent.fetchNodes).toHaveBeenCalled();
      // This machine had no node at all, so the answer is "created", not
      // "started" — the launch dialog's wording, now shared by every surface.
      expect(h.addToast).toHaveBeenCalledWith(
        expect.objectContaining({ message: "agentList.localNodeCreated" }),
      );
    });
    expect(h.invoke).not.toHaveBeenCalledWith("install_from_hub", expect.anything());
    expect(h.invoke).not.toHaveBeenCalledWith("install_agent", expect.anything());
  });

  it("reports an already-running local node and still reconciles the list", async () => {
    h.agent.nodes = [];
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "create_local_node") return { already_running: true };
      if (command === "fetch_hub_index") {
        return { schema_version: 2, base_url: "https://hub.acowork.ai", agents: [SAFE_AGENT] };
      }
      if (command === "list_local_agent_packages") return { rows: [], warning: null };
      throw new Error(`unexpected command: ${command}`);
    });
    await renderLibraryTab();
    fireEvent.click(await screen.findByRole("button", { name: "agentHub.startLocalNode" }));
    await waitFor(() =>
      expect(h.addToast).toHaveBeenCalledWith(
        expect.objectContaining({ message: "agentList.localNodeAlreadyRunning" }),
      ),
    );
    expect(h.agent.fetchNodes).toHaveBeenCalled();
  });

  it("surfaces a start failure without overwriting the install error", async () => {
    h.agent.nodes = [];
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "create_local_node") throw new Error("spawn denied");
      if (command === "fetch_hub_index") {
        return { schema_version: 2, base_url: "https://hub.acowork.ai", agents: [SAFE_AGENT] };
      }
      if (command === "list_local_agent_packages") return { rows: [], warning: null };
      throw new Error(`unexpected command: ${command}`);
    });
    await renderLibraryTab();
    fireEvent.click(await screen.findByRole("button", { name: "agentHub.startLocalNode" }));
    await waitFor(() =>
      expect(h.addToast).toHaveBeenCalledWith(expect.objectContaining({ type: "error" })),
    );
    expect(screen.queryByText("agentList.errorCreateLocalNode")).toBeNull();
  });

  it("builds a real, copyable remote command without executing anything", async () => {
    h.agent.nodes = [];
    await renderLibraryTab();
    const guide = await screen.findByRole("button", { name: "agentHub.remoteNodeGuide" });
    // No token is minted until the user actually opens the guide.
    expect(h.invoke).not.toHaveBeenCalledWith("build_remote_node_command");

    fireEvent.click(guide);
    expect(
      await screen.findByText(
        "acowork://enroll?gateway=http%3A%2F%2F10.0.0.5%3A19876&token=tok-remote-113",
      ),
    ).toBeDefined();
    fireEvent.click(await screen.findByRole("button", { name: "agentHub.remoteNodeCliToggle" }));
    expect(
      await screen.findByText(
        "acowork-node start --gateway 10.0.0.5:1883 --token tok-remote-113",
      ),
    ).toBeDefined();
    await waitFor(() =>
      expect(h.invoke).toHaveBeenCalledWith("build_remote_node_command"),
    );
    expect(
      h.invoke.mock.calls.filter(([cmd]) => cmd === "build_remote_node_command"),
    ).toHaveLength(1);
    expect(h.invoke).not.toHaveBeenCalledWith("create_local_node");
    expect(screen.getByRole("button", { name: "agentHub.remoteNodeCopyEnroll" })).toBeDefined();
    expect(screen.getByRole("button", { name: "agentHub.remoteNodeCopyCli" })).toBeDefined();

    // Host starts as a click-to-edit address; open the field then replace it.
    fireEvent.click(screen.getByRole("button", { name: "agentHub.remoteNodeHostEdit" }));
    const host = screen.getByRole("textbox", { name: "agentHub.remoteNodeHost" });
    fireEvent.change(host, { target: { value: "gateway.internal" } });
    expect(
      await screen.findByText(
        "acowork://enroll?gateway=http%3A%2F%2Fgateway.internal%3A19876&token=tok-remote-113",
      ),
    ).toBeDefined();
    expect(
      await screen.findByText(
        "acowork-node start --gateway gateway.internal:1883 --token tok-remote-113",
      ),
    ).toBeDefined();
  });

  it("cannot be turned into a different shell command by the editable host", async () => {
    h.agent.nodes = [];
    await renderLibraryTab();
    fireEvent.click(await screen.findByRole("button", { name: "agentHub.remoteNodeGuide" }));
    fireEvent.click(await screen.findByRole("button", { name: "agentHub.remoteNodeCliToggle" }));
    await screen.findByText(
      "acowork-node start --gateway 10.0.0.5:1883 --token tok-remote-113",
    );

    fireEvent.click(screen.getByRole("button", { name: "agentHub.remoteNodeHostEdit" }));
    const host = screen.getByRole("textbox", { name: "agentHub.remoteNodeHost" });
    fireEvent.change(host, { target: { value: "gw; rm -rf $HOME `id`" } });
    // Shell metacharacters and whitespace never reach the copyable command.
    expect(
      await screen.findByText(
        "acowork-node start --gateway gwrm-rfHOMEid:1883 --token tok-remote-113",
      ),
    ).toBeDefined();
  });

  it("brackets an IPv6 suggested host before appending the port", async () => {
    h.agent.nodes = [];
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "fetch_hub_index") {
        return { schema_version: 2, base_url: "https://hub.acowork.ai", agents: [SAFE_AGENT] };
      }
      if (command === "list_local_agent_packages") return { rows: [], warning: null };
      if (command === "build_remote_node_command") {
        return {
          mqtt_port: 1883,
          http_port: 19876,
          token: "tok-v6",
          token_ttl_seconds: 3600,
          suggested_host: "::1",
        };
      }
      throw new Error(`unexpected command: ${command}`);
    });
    await renderLibraryTab();
    fireEvent.click(await screen.findByRole("button", { name: "agentHub.remoteNodeGuide" }));
    expect(
      await screen.findByText(
        "acowork://enroll?gateway=http%3A%2F%2F%5B%3A%3A1%5D%3A19876&token=tok-v6",
      ),
    ).toBeDefined();
    fireEvent.click(await screen.findByRole("button", { name: "agentHub.remoteNodeCliToggle" }));
    expect(
      await screen.findByText("acowork-node start --gateway [::1]:1883 --token tok-v6"),
    ).toBeDefined();
  });

  it("re-reads the node topology when it opens, instead of trusting the store snapshot", async () => {
    // Cold start: AgentList fetched before the Gateway's node announced
    // itself, so the store is empty while `GET /api/nodes` is not. The
    // dialog must ask again on open (ADR-113 D6) — otherwise the empty
    // state is permanent and "Start local node" looks like the only fix.
    h.agent.nodes = [];
    await renderLibraryTab();
    expect(h.agent.fetchNodes).toHaveBeenCalled();
  });

  it("does not let a leading dash turn the host into a CLI option", async () => {
    h.agent.nodes = [];
    await renderLibraryTab();
    fireEvent.click(await screen.findByRole("button", { name: "agentHub.remoteNodeGuide" }));
    fireEvent.click(await screen.findByRole("button", { name: "agentHub.remoteNodeCliToggle" }));
    await screen.findByText(
      "acowork-node start --gateway 10.0.0.5:1883 --token tok-remote-113",
    );

    fireEvent.click(screen.getByRole("button", { name: "agentHub.remoteNodeHostEdit" }));
    const host = screen.getByRole("textbox", { name: "agentHub.remoteNodeHost" });
    fireEvent.change(host, { target: { value: "--help.evil" } });
    expect(
      await screen.findByText(
        "acowork-node start --gateway help.evil:1883 --token tok-remote-113",
      ),
    ).toBeDefined();
  });

  it("blocks installs to a node the caller cannot manage", async () => {
    h.agent.nodes = [{ ...ONLINE_NODE, can_manage: false }];
    await renderLibraryTab();
    expect(await screen.findByText("agentHub.noAvailableNode")).toBeDefined();
    expect(await screen.findByText("agentHub.noNodeDetailNotManageable")).toBeDefined();
    const buttons = await screen.findAllByRole("button", { name: "agentHub.install" });
    for (const button of buttons) expect(button.hasAttribute("disabled")).toBe(true);
    fireEvent.click(buttons[0]);
    expect(h.invoke).not.toHaveBeenCalledWith("install_from_hub", expect.anything());
  });

  it("blocks installs to an online node whose control plane is not ready", async () => {
    h.agent.nodes = [{ ...ONLINE_NODE, control_ready: false }];
    await renderLibraryTab();
    expect(await screen.findByText("agentHub.noAvailableNode")).toBeDefined();
    expect(await screen.findByText("agentHub.noNodeDetailNotReady")).toBeDefined();
    for (const button of await screen.findAllByRole("button", { name: "agentHub.install" })) {
      expect(button.hasAttribute("disabled")).toBe(true);
    }
  });

  it("still accepts an older Gateway that omits readiness fields", async () => {
    // control_ready / can_manage are optional for wire compatibility: the
    // final gate stays with the Gateway's ensure_node_ready().
    h.agent.nodes = [{ node_id: "n1", online: true, node_name: "Legacy" }];
    await renderLibraryTab();
    expect(screen.queryByText("agentHub.noAvailableNode")).toBeNull();
    const buttons = await screen.findAllByRole("button", { name: "agentHub.install" });
    expect(buttons.every((b) => !b.hasAttribute("disabled"))).toBe(true);
  });

  it("pre-selects the node the entry point came from when several are online", async () => {
    h.agent.nodes = [ONLINE_NODE, { ...ONLINE_NODE, node_id: "n2", node_name: "Server" }];
    await renderLibraryTab({ initialNodeId: "n2" });
    const select = await screen.findByRole("combobox", { name: "agentHub.targetNode" });
    expect((select as HTMLSelectElement).value).toBe("n2");
  });
});

describe("catalog failure (REQ-012)", () => {
  it("shows a retry instead of an empty library", async () => {
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "fetch_hub_index") throw new Error("Hub answered text/html");
      if (command === "list_local_agent_packages") return { rows: [], warning: null };
      throw new Error(`unexpected command: ${command}`);
    });
    await renderLibraryTab();
    expect(await screen.findByText(/Hub answered text\/html/)).toBeDefined();
    expect(screen.getByRole("button", { name: "agentHub.retry" })).toBeDefined();
  });

  // REQ-022 / A2: a dead Hub must not touch the Local tab — it is a directory
  // read, and the warm-up failure is not surfaced as a dialog toast.
  it("keeps the Local tab usable while the Hub is unreachable", async () => {
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "fetch_hub_index") throw new Error("offline");
      if (command === "list_local_agent_packages") return { rows: [LOCAL_ROW], warning: null };
      if (command === "inspect_local_package") {
        return { file_name: "picked.bot", size_bytes: 4096, agent_id: "com.acowork.local" };
      }
      throw new Error(`unexpected command: ${command}`);
    });
    renderOpen();
    await screen.findByText("Demo");
    expect(h.addToast).not.toHaveBeenCalled();

    fireEvent.click(screen.getByText("agentHub.localAddFile"));
    await waitFor(() => expect(h.open).toHaveBeenCalled());
    h.open.mockResolvedValue("C:\pkgs\picked.bot");
    fireEvent.click(screen.getByText("agentHub.localAddFile"));
    await waitFor(() => expect(screen.getByText("picked.bot")).toBeDefined());
    // The pending card is the last install button in the body; the row above it
    // belongs to the library file.
    const installs = screen.getAllByRole("button", { name: "agentHub.install" });
    expect(installs.at(-1)!.hasAttribute("disabled")).toBe(false);
  });
});

describe("local agent library (REQ-021..032)", () => {
  function mockLibrary(rows: unknown[], warning: string | null = null) {
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "fetch_hub_index") throw new Error("offline");
      if (command === "list_local_agent_packages") return { rows, warning };
      if (command === "inspect_local_package") {
        return { file_name: "picked.bot", size_bytes: 4096, agent_id: "com.acowork.local" };
      }
      if (command === "ensure_local_agent") {
        return { agent_id: "com.acowork.demo", instance_id: "inst-ensured", already_present: false };
      }
      if (command === "install_agent") return { ok: true };
      throw new Error(`unexpected command: ${command}`);
    });
  }

  // F13: N files, ONE invoke.
  it("enumerates the library with a single command call", async () => {
    mockLibrary([LOCAL_ROW, LOCAL_ROW_V2]);
    renderOpen();
    await screen.findAllByText("Demo");

    const calls = h.invoke.mock.calls.filter(([command]) => command === "list_local_agent_packages");
    expect(calls).toHaveLength(1);
    expect(h.invoke).not.toHaveBeenCalledWith("inspect_local_package", expect.anything());
  });

  // REQ-024: the row shows the manifest's own identity, not the filename.
  it("renders name, version, agent id, size and permission count per row", async () => {
    mockLibrary([LOCAL_ROW]);
    renderOpen();

    expect(await screen.findByText("Demo")).toBeDefined();
    expect(screen.getByText("v1.0.0")).toBeDefined();
    expect(screen.getByText("com.acowork.demo")).toBeDefined();
    expect(screen.getByText("com.acowork.demo-1.0.0.bot")).toBeDefined();
    expect(screen.getByText("4.0 KB")).toBeDefined();
    expect(screen.getByText("agentHub.localPermissionCount")).toBeDefined();
  });

  // REQ-030 / F15 / A9: two versions of one package are two rows.
  it("keeps two versions of the same agent as separate rows", async () => {
    mockLibrary([LOCAL_ROW, LOCAL_ROW_V2]);
    renderOpen();
    await screen.findByText("v1.0.0");
    expect(screen.getByText("v1.1.0")).toBeDefined();
    expect(screen.getAllByRole("button", { name: "agentHub.install" })).toHaveLength(2);
  });

  // REQ-026 / D11: the primary button is the idempotent ensure, and the
  // instance it selects is the one the Gateway acked (ADR-073).
  it("installs a row through ensure and selects the acked instance", async () => {
    mockLibrary([LOCAL_ROW]);
    const closed = renderOpen();
    fireEvent.click(await screen.findByRole("button", { name: "agentHub.install" }));

    await waitFor(() =>
      expect(h.invoke).toHaveBeenCalledWith("ensure_local_agent", {
        packagePath: LOCAL_ROW.path,
        nodeId: "n1",
      }),
    );
    // Never the non-idempotent path.
    expect(h.invoke).not.toHaveBeenCalledWith("install_agent", expect.anything());
    await waitFor(() => expect(h.agent.selectAgent).toHaveBeenCalledWith("inst-ensured"));
    expect(h.addToast).toHaveBeenCalledWith(expect.objectContaining({ type: "success" }));
    // And the dialog stays open: the next install is clicked here, not in a
    // freshly reopened one.
    expect(closed).not.toContain("closed");
  });

  // The two tabs pack identically: one agent per cell, two cells per row once
  // the dialog is wide. Pinned as an equality of the container class, because
  // the point is that the two lists cannot drift apart — re-tuning one grid
  // must re-tune the other.
  it("packs the rows in the same grid as the Hub tab", async () => {
    // Both commands answer from the start: the Hub index is warmed on open
    // (REQ-022), so a mock installed later would arrive after its fetch.
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "fetch_hub_index") {
        return { schema_version: 2, base_url: "https://hub.acowork.ai", agents: [SAFE_AGENT] };
      }
      if (command === "list_local_agent_packages") {
        return { rows: [LOCAL_ROW, LOCAL_ROW_V2], warning: null };
      }
      throw new Error(`unexpected command: ${command}`);
    });
    renderOpen();

    const localCards = await screen.findAllByRole("article");
    expect(localCards).toHaveLength(2);
    const localGrid = localCards[0].parentElement as HTMLElement;
    expect(localGrid.className).toContain("grid-cols-1");
    expect(localGrid.className).toContain("lg:grid-cols-2");

    // Same dialog, other tab: the catalog's cards must sit in the same grid.
    fireEvent.click(screen.getByRole("tab", { name: "agentHub.tabLibrary" }));
    const hubCards = await screen.findAllByRole("article");
    expect((hubCards[0].parentElement as HTMLElement).className).toBe(localGrid.className);
  });

  // REQ-025 amended: the add entry is the first cell of the grid. Pinned by
  // position, because the whole point is that it does not drift to the end of a
  // list that keeps growing.
  // Same surface as an agent cell: it sits in the same grid, so a tile with no
  // fill reads as a gap in the list rather than an entry.
  it("gives the add entry the same card surface as an agent", async () => {
    mockLibrary([LOCAL_ROW]);
    renderOpen();

    const addEntry = await screen.findByRole("button", { name: /agentHub.localAddFile/ });
    const agentCard = (await screen.findAllByRole("article"))[0];
    for (const cls of ["bg-panel-block", "rounded-md", "border"]) {
      expect(addEntry.className).toContain(cls);
      expect(agentCard.className).toContain(cls);
    }
  });

  it("puts the add entry in the first cell, ahead of every agent", async () => {
    mockLibrary([LOCAL_ROW, LOCAL_ROW_V2]);
    renderOpen();

    const firstCard = (await screen.findAllByRole("article"))[0];
    const grid = firstCard.parentElement as HTMLElement;
    const addEntry = screen.getByRole("button", { name: /agentHub.localAddFile/ });
    expect(addEntry.parentElement).toBe(grid);
    expect(grid.firstElementChild).toBe(addEntry);
  });

  // REQ-025 on an empty library: the picked file still has a card, inside the
  // same grid — the pending row must not depend on there being library rows.
  it("shows the pending picked file even when the library is empty", async () => {
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "fetch_hub_index") throw new Error("offline");
      if (command === "list_local_agent_packages") return { rows: [], warning: null };
      if (command === "inspect_local_package") {
        return { file_name: "picked.bot", size_bytes: 4096, agent_id: "com.acowork.local" };
      }
      throw new Error(`unexpected command: ${command}`);
    });
    renderOpen();

    await screen.findByText("agentHub.localEmpty");
    h.open.mockResolvedValue("C:\pkgs\picked.bot");
    fireEvent.click(await screen.findByRole("button", { name: /agentHub.localAddFile/ }));

    expect(await screen.findByText("picked.bot")).toBeDefined();
    const pendingCard = screen.getByText("picked.bot").closest("div.grid");
    expect(pendingCard?.className).toContain("lg:grid-cols-2");
  });

  // The Local card is the Hub card's skeleton — avatar, name + role, chip row —
  // with the same chip sources read out of the archive, so the two tabs read as
  // one list in two sources rather than two designs.
  it("renders the role, the packed avatar and the chip row like a Hub card", async () => {
    mockLibrary([LOCAL_ROW]);
    renderOpen();

    expect(await screen.findByText("Demo Manager")).toBeDefined();
    // labels → capability keys → skill names, capped at four.
    expect(screen.getByText("demo")).toBeDefined();
    expect(screen.getByText("testing")).toBeDefined();
    expect(screen.getByText("demo_run")).toBeDefined();
    expect(screen.getByText("demo-skill")).toBeDefined();
    // Capped: the fifth source never renders.
    expect(screen.queryByText("demo-extra")).toBeNull();

    const avatar = screen.getByRole("img", { name: "com.acowork.demo" }) as HTMLImageElement;
    expect(avatar.getAttribute("src")).toBe(LOCAL_AVATAR);
  });

  // Regression: a published package that keeps its builtin icon declares
  // `builtin_avatar = "icon-15"` and ships no `assets/`. The row must draw that
  // icon — it used to arrive as "no avatar" and render a letter block.
  it("draws a builtin avatar instead of a letter block", async () => {
    mockLibrary([{ ...LOCAL_ROW, avatar: { kind: "builtin", icon_id: "icon-15" } }]);
    renderOpen();

    await screen.findByText("Demo");
    const avatar = screen.getByRole("img", { name: "icon-15" }) as HTMLImageElement;
    expect(avatar.getAttribute("src")).toBe(BUILTIN_ICONS["icon-15"]);
    // The letter block is not used for an identified row.
    expect(screen.queryByLabelText("Demo")).toBeNull();
  });

  // No avatar at all → ADR-017's last step, the deterministic icon keyed by
  // `agent_id` — the same picture the Hub card shows for that agent.
  it("falls back to the deterministic icon when the package has no avatar", async () => {
    mockLibrary([{ ...LOCAL_ROW, avatar: null }]);
    renderOpen();

    await screen.findByText("Demo");
    const avatar = screen.getByRole("img") as HTMLImageElement;
    expect(avatar.getAttribute("src")).toBe(
      BUILTIN_ICONS[pickDeterministicBuiltinIconId("com.acowork.demo") ?? "icon-01"],
    );
  });

  // An unreadable file has no `agent_id`, so there is no identity to key an icon
  // by — the letter block is the honest placeholder.
  it("uses the letter block only when the file could not be parsed", async () => {
    mockLibrary([LOCAL_ROW_BROKEN]);
    renderOpen();

    expect(await screen.findByLabelText("broken.bot")).toBeDefined();
    expect(screen.getByLabelText("broken.bot").textContent).toBe("B");
  });

  // A6: the row button is disabled while its own install is in flight, so a
  // double click cannot queue a second ensure. Two independent guards apply —
  // the disabled attribute and the serialized install lock — which is why the
  // assertion is on the command count, not on the DOM.
  it("ignores a second click on the same row while the install is in flight", async () => {
    let release: () => void = () => {};
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "fetch_hub_index") throw new Error("offline");
      if (command === "list_local_agent_packages") return { rows: [LOCAL_ROW], warning: null };
      if (command === "ensure_local_agent") {
        return new Promise((resolve) => {
          release = () =>
            resolve({ agent_id: "com.acowork.demo", instance_id: "inst-ensured", already_present: false });
        });
      }
      throw new Error(`unexpected command: ${command}`);
    });
    renderOpen();

    const install = await screen.findByRole("button", { name: "agentHub.install" });
    fireEvent.click(install);
    await waitFor(() => expect(install.hasAttribute("disabled")).toBe(true));
    fireEvent.click(install);

    release();
    await waitFor(() => expect(h.agent.selectAgent).toHaveBeenCalledWith("inst-ensured"));
    const ensures = h.invoke.mock.calls.filter(([command]) => command === "ensure_local_agent");
    expect(ensures).toHaveLength(1);
  });

  it("reports an already-present package as info instead of a new install", async () => {
    h.invoke.mockImplementation(async (command: string) => {
      if (command === "fetch_hub_index") throw new Error("offline");
      if (command === "list_local_agent_packages") return { rows: [LOCAL_ROW], warning: null };
      if (command === "ensure_local_agent") {
        return { agent_id: "com.acowork.demo", instance_id: "inst-existing", already_present: true };
      }
      throw new Error(`unexpected command: ${command}`);
    });
    renderOpen();
    fireEvent.click(await screen.findByRole("button", { name: "agentHub.install" }));

    await waitFor(() => expect(h.addToast).toHaveBeenCalledWith(expect.objectContaining({ type: "info" })));
    expect(h.agent.selectAgent).toHaveBeenCalledWith("inst-existing");
  });

  // REQ-027: once the node holds this file's version, the row's 安装 button is
  // the non-idempotent `/install` — that is where a second instance comes from.
  it("installs another instance from the row through /install", async () => {
    h.agent.agents = installedEntry("com.acowork.demo", "inst-old", "n1", LOCAL_ROW.version);
    mockLibrary([LOCAL_ROW]);
    const closed = renderOpen();
    fireEvent.click(await screen.findByRole("button", { name: "agentHub.installAnother" }));

    await waitFor(() => expect(h.agent.installAgent).toHaveBeenCalledWith(LOCAL_ROW.path, "n1"));
    expect(h.invoke).not.toHaveBeenCalledWith("ensure_local_agent", expect.anything());
    // The dialog stays open here too — the row menu is one of the four
    // install paths, and every success keeps the surface up.
    expect(closed).not.toContain("closed");
  });

  // A8 / PRD §14.4: one unreadable file marks its own row; the others stay
  // usable and the reason is shown verbatim.
  it("marks a broken file and keeps the other rows installable", async () => {
    mockLibrary([LOCAL_ROW_BROKEN, LOCAL_ROW]);
    renderOpen();

    expect(await screen.findByText("agentHub.localBrokenFile")).toBeDefined();
    const installs = screen.getAllByRole("button", { name: "agentHub.install" });
    // The broken row keeps its button (disabled, titled with the reason); the
    // readable row is still installable.
    expect(installs.filter((b) => !b.hasAttribute("disabled"))).toHaveLength(1);
    // The broken row has no identity to show, but it is listed: the user put
    // that file there and has to be able to see it.
    expect(screen.getByText("broken.bot")).toBeDefined();
  });

  // REQ-028 / A4: an empty library explains itself and still offers the entry.
  it("shows the empty state with the raw reason and the add entry", async () => {
    mockLibrary([], "C:\lib does not exist: 系统找不到指定的文件。 (os error 2)");
    renderOpen();

    expect(await screen.findByText("agentHub.localEmpty")).toBeDefined();
    expect(screen.getByText(/os error 2/)).toBeDefined();
    const add = screen.getByText("agentHub.localAddFile").closest("button")!;
    expect(add.hasAttribute("disabled")).toBe(false);
  });

  // REQ-032: one enumeration per open, no watcher, no polling.
  it("re-enumerates when the dialog is reopened", async () => {
    mockLibrary([LOCAL_ROW]);
    const { rerender } = render(<AgentLibraryDialog open onClose={() => {}} />);
    await screen.findByText("Demo");

    rerender(<AgentLibraryDialog open={false} onClose={() => {}} />);
    rerender(<AgentLibraryDialog open onClose={() => {}} />);

    await waitFor(() =>
      expect(
        h.invoke.mock.calls.filter(([command]) => command === "list_local_agent_packages"),
      ).toHaveLength(2),
    );
  });
});

describe("local file tab (REQ-011 / REQ-020)", () => {
  async function openLocalTab() {
    const closed = renderOpen();
    fireEvent.click(await screen.findByRole("tab", { name: "agentHub.tabLocal" }));
    // The dialog claims the window-level drop channel while mounted.
    await waitFor(() => expect(h.dropHandler).not.toBeNull());
    return closed;
  }

  it("refuses a dropped file that is not an .bot package", async () => {
    await openLocalTab();
    h.dropHandler!({ payload: ["C:\\notes\\todo.txt"] });
    expect(await screen.findByText("agentHub.notAgentFile")).toBeDefined();
    expect(h.invoke).not.toHaveBeenCalledWith("inspect_local_package", expect.anything());
  });

  // D6: `.agent` is no longer a package. The client-side check is the first
  // gate a dropped file meets, so it has to name the extension the app now
  // ships — a `.bot` that lands here and a `.agent` that does not.
  it("refuses a dropped .agent now that packages are .bot", async () => {
    await openLocalTab();
    h.dropHandler!({ payload: ["C:\\pkgs\\legacy.agent"] });
    expect(await screen.findByText("agentHub.notAgentFile")).toBeDefined();
    expect(h.invoke).not.toHaveBeenCalledWith("inspect_local_package", expect.anything());
  });

  it("accepts a dropped .bot and installs it through the local path", async () => {
    await openLocalTab();
    h.dropHandler!({ payload: ["C:\\pkgs\\picked.bot"] });

    expect(await screen.findByText("picked.bot")).toBeDefined();
    fireEvent.click(screen.getByRole("button", { name: "agentHub.install" }));
    await waitFor(() => expect(h.agent.installAgent).toHaveBeenCalled());
  });

  // The picker's `filters` is what decides whether a `.bot` file is even
  // selectable in the OS dialog. Nothing else in the code path can compensate
  // for a wrong value here, and the failure is invisible to every Rust test.
  it("asks the file picker for .bot packages", async () => {
    await openLocalTab();
    h.open.mockResolvedValue(null);
    fireEvent.click(screen.getByText("agentHub.localAddFile"));

    await waitFor(() => expect(h.open).toHaveBeenCalled());
    expect(h.open).toHaveBeenCalledWith(
      expect.objectContaining({
        multiple: false,
        filters: [{ name: "agentList.filterAgentPackage", extensions: ["bot"] }],
      }),
    );
  });

  // The picked-file card is a one-shot: it names a file that, once installed,
  // has no reason to stay on screen. Leaving it up would put a second
  // non-idempotent `/install` of the same path one click away — in a dialog
  // that now stays open after a success.
  it("clears the pending picked file after its install succeeds", async () => {
    const closed = await openLocalTab();
    h.dropHandler!({ payload: ["C:\\pkgs\\picked.bot"] });

    fireEvent.click(await screen.findByRole("button", { name: "agentHub.install" }));
    await waitFor(() => expect(h.agent.installAgent).toHaveBeenCalled());

    await waitFor(() => expect(screen.queryByText("picked.bot")).toBeNull());
    expect(closed).not.toContain("closed");
  });

  // F8 / ADR-073: the local path returns the acked INSTANCE key. Selecting the
  // package id instead would highlight an older instance of the same package.
  it("selects the instance the install acked, not the package id", async () => {
    await openLocalTab();
    h.dropHandler!({ payload: ["C:\\pkgs\\picked.bot"] });

    fireEvent.click(await screen.findByRole("button", { name: "agentHub.install" }));
    await waitFor(() => expect(h.agent.selectAgent).toHaveBeenCalledWith("inst-local"));
    expect(h.agent.selectAgent).not.toHaveBeenCalledWith("com.acowork.local");
  });

  // REQ-020: the claim is the only thing keeping a dropped package out of the
  // chat attachment list — leaking it would disable attachments for the whole
  // session.
  it("releases the window-level drop claim when it closes", async () => {
    await openLocalTab();
    expect(isFileDropClaimed()).toBe(true);

    cleanup();
    await waitFor(() => expect(isFileDropClaimed()).toBe(false));
  });
});
