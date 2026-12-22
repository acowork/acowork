//! ADR-104: the Create Agent wizard's observable behaviour, step by step.
//!
//! The mapping rules (`"" ≠ 0`, absent ≠ empty, capability rows) are pinned by
//! `lib/createWizardDraft.test.ts` — repeating them here would test the same
//! function twice. This suite covers what only a rendered dialog can show:
//!
//!   1. all six steps exist and the gate is what stops the user
//!   2. the four new input kinds (labels / `[config]` / `[[mcp_servers]]` /
//!      `[capabilities.*]`) actually reach the draft
//!   3. **preview and create send the same draft** — the single-construction
//!      point that made the old hand-built TOML preview drift
//!   4. warnings do not block, errors do
//!
//! `invoke` is mocked at the Tauri boundary, so every assertion is on the wire
//! payload the Rust command would receive.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, waitFor, within } from "@testing-library/react";
import i18n from "../../i18n";

const invoke = vi.hoisted(() => vi.fn());
const openDialog = vi.hoisted(() => vi.fn());
// `convertFileSrc` only runs when a local image is picked; identity keeps the
// assertion on the picked path readable.
vi.mock("@tauri-apps/api/core", () => ({ invoke, convertFileSrc: (p: string) => p }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: openDialog }));

const fetchMcpPresets = vi.hoisted(() => vi.fn());
vi.mock("../../lib/mcpPresets", async () => {
  const actual = await vi.importActual<typeof import("../../lib/mcpPresets")>("../../lib/mcpPresets");
  return { ...actual, fetchMcpPresets };
});

// The step-3 second-level tool list probes the hosted server's live
// `tools/list`. Mocked at the module boundary: the wizard must be tested
// against a *fixed* advertised tool set, not against whatever the local
// Gateway happens to serve.
const fetchHostedMcpTools = vi.hoisted(() => vi.fn());
vi.mock("../../lib/hostedMcpTools", async () => {
  const actual = await vi.importActual<typeof import("../../lib/hostedMcpTools")>("../../lib/hostedMcpTools");
  return { ...actual, fetchHostedMcpTools };
});

import { CreateWizard } from "./CreateWizard";
import type { McpPreset } from "../../lib/mcpPresets";
import type { NodeInfo } from "../../lib/types";
import { useAgentStore } from "../../stores/agentStore";

function node(id: string, name?: string): NodeInfo {
  return {
    node_id: id,
    online: true,
    control_ready: true,
    can_manage: true,
    node_name: name ?? id,
    capabilities: [],
  };
}

const PRESET: McpPreset = {
  id: "brave-search",
  name: "Brave Search",
  description: "Privacy-first web search",
  category: "search" as McpPreset["category"],
  transport: "stdio" as McpPreset["transport"],
  command: "npx",
  args: ["-y", "@brave/mcp"],
  required_env: ["BRAVE_API_KEY"],
  install_hint: "Set BRAVE_API_KEY",
  icon: "Search",
  install: {
    method: "npm",
    package: "@brave/mcp",
    requires_npm: true,
    requires_uvx: false,
    requires_docker: false,
    post_install_note: null,
  } as unknown as McpPreset["install"],
};

const BUILTIN_TOOLS = [
  { name: "bash", description: "Run shell commands" },
  { name: "file_read", description: "Read a file" },
];

/** What `default_system_prompt` answers — the real one lives in Rust. */
const DEFAULT_PROMPT = "You are Agent, an AI assistant.";

/** What the mocked `pm` server advertises on `tools/list`. */
const PM_TOOLS = [
  { name: "pm_list_projects", description: "List all projects." },
  { name: "pm_create_task", description: "Create a task." },
  { name: "pm_claim_task", description: "Claim a task." },
];

/** Route `invoke` by command name; anything unmocked fails loudly. */
function wireInvoke(overrides: Record<string, (args: unknown) => unknown> = {}) {
  invoke.mockImplementation(async (cmd: string, args: unknown) => {
    if (overrides[cmd]) return overrides[cmd](args);
    switch (cmd) {
      case "list_builtin_tools":
        return BUILTIN_TOOLS;
      case "list_local_agent_packages":
        return { rows: [], warning: null };
      case "default_system_prompt":
        return DEFAULT_PROMPT;
      case "parse_skill_zip_preview":
        return { name: "requirements-analysis", description: "Collect requirements", tool_deps: ["file_read"] };
      case "preview_manifest":
        return { toml: 'agent_id = "com.example.agent"', errors: [], warnings: [] };
      case "create_agent":
        return "com.example.agent";
      default:
        throw new Error(`unexpected invoke: ${cmd}`);
    }
  });
}

function lastDraftFor(cmd: string): Record<string, unknown> {
  const call = invoke.mock.calls.filter((c) => c[0] === cmd).at(-1);
  if (!call) throw new Error(`${cmd} was never invoked`);
  return (call[1] as { draft: Record<string, unknown> }).draft;
}

let onCreated: ReturnType<typeof vi.fn>;
let onClose: ReturnType<typeof vi.fn>;

function renderWizard(initialNodeId: string | null = "n1") {
  return render(
    <CreateWizard open initialNodeId={initialNodeId} onCreated={onCreated} onClose={onClose} />,
  );
}

const next = () => screen.getByRole("button", { name: /Next|下一步|次へ/ });
const back = () => screen.getByRole("button", { name: /Back|上一步/ });

/**
 * Advance one *asking* step: the Prompt sheet is prefilled and gates nothing,
 * so "the next step" in these tests means the next step that has fields to
 * fill. Prompt-specific behaviour is covered in its own describe block, which
 * clicks `next()` directly.
 */
function nextStep() {
  fireEvent.click(next());
  if (screen.queryByLabelText("System prompt")) fireEvent.click(next());
}

async function fillBasics(agentId = "com.example.agent", name = "Agent") {
  fireEvent.change(screen.getByLabelText("Bot ID"), { target: { value: agentId } });
  fireEvent.change(screen.getByLabelText("Name"), { target: { value: name } });
}

beforeEach(async () => {
  await i18n.changeLanguage("en");
  useAgentStore.setState({ agents: {}, nodes: [node("n1", "Workstation")] });
  invoke.mockReset();
  openDialog.mockReset();
  fetchMcpPresets.mockReset();
  fetchMcpPresets.mockResolvedValue([PRESET]);
  fetchHostedMcpTools.mockReset();
  fetchHostedMcpTools.mockResolvedValue(PM_TOOLS);
  onCreated = vi.fn();
  onClose = vi.fn();
  wireInvoke();
});

describe("CreateWizard — step rail", () => {
  it("offers all seven steps, in order", () => {
    renderWizard();
    for (const label of [
      "Basic",
      "Prompt",
      "Model & Params",
      "Tools & MCP",
      "Skills & Capabilities",
      "Specialists",
      "Preview",
    ]) {
      expect(screen.getByText(label), label).toBeTruthy();
    }
  });
});

describe("CreateWizard — step 1: identity and labels", () => {
  it("does not advance on an invalid step, and only complains after the user tries", async () => {
    renderWizard();
    // Nothing is flagged before the user acts — an empty form is not an error.
    expect(screen.queryByText(/Bot ID must be reverse-domain/)).toBeNull();
    expect(screen.queryByText(/A name is required/)).toBeNull();

    nextStep();
    // Still on step 1, and now the problems are spelled out.
    expect(screen.getByLabelText("Bot ID")).toBeTruthy();
    expect(screen.getByText(/Bot ID must be reverse-domain/)).toBeTruthy();
    expect(screen.getByText(/A name is required/)).toBeTruthy();

    await fillBasics("not-a-domain", "Agent");
    nextStep();
    expect(screen.getByLabelText("Bot ID")).toBeTruthy();

    await fillBasics("com.example.agent", "Agent");
    // The list clears itself once the fields are valid.
    expect(screen.queryByText(/Bot ID must be reverse-domain/)).toBeNull();
    nextStep();
    // Advanced to step 2 (config).
    expect(screen.queryByLabelText("Bot ID")).toBeNull();
  });

  it("refuses an invalid label and keeps it out of the draft", async () => {
    renderWizard();
    await fillBasics();
    const input = screen.getByLabelText("Labels");
    fireEvent.change(input, { target: { value: "Not Valid" } });
    fireEvent.keyDown(input, { key: "Enter" });

    expect(screen.getByText(/not a valid label/)).toBeTruthy();
    // No chip was created.
    expect(screen.queryByRole("button", { name: "Remove label Not Valid" })).toBeNull();

    fireEvent.change(input, { target: { value: "project-management" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(screen.getByRole("button", { name: "Remove label project-management" })).toBeTruthy();
  });

  it("carries labels into the draft", async () => {
    renderWizard();
    await fillBasics();
    const input = screen.getByLabelText("Labels");
    for (const label of ["project-management", "agile"]) {
      fireEvent.change(input, { target: { value: label } });
      fireEvent.keyDown(input, { key: "Enter" });
    }
    nextStep();
    // Step 2 is config — walk straight to preview.
    while (!screen.queryByText("Review your bot")) nextStep();

    await waitFor(() => expect(lastDraftFor("preview_manifest").labels).toEqual([
      "project-management",
      "agile",
    ]));
  });
});

describe("CreateWizard — step 1: avatar", () => {
  it("carries a builtin icon into the draft", async () => {
    renderWizard();
    await fillBasics();
    fireEvent.click(screen.getByLabelText("Avatar"));
    fireEvent.click(screen.getByTitle("icon-03"));
    while (!screen.queryByText("Review your bot")) nextStep();

    await waitFor(() =>
      expect(lastDraftFor("preview_manifest").builtin_avatar).toBe("icon-03"),
    );
    expect(lastDraftFor("preview_manifest").avatar_file_path).toBeUndefined();
  });

  it("carries a picked local image as a path the backend packages", async () => {
    openDialog.mockResolvedValue("C:\\pics\\me.png");
    renderWizard();
    await fillBasics();
    // Pick a builtin icon first: a later image pick must clear it — one
    // avatar axis reaches the manifest.
    fireEvent.click(screen.getByLabelText("Avatar"));
    fireEvent.click(screen.getByTitle("icon-05"));
    fireEvent.click(screen.getByLabelText("Avatar"));
    fireEvent.click(screen.getByText("Local image"));
    fireEvent.click(screen.getByLabelText("Pick an image"));
    while (!screen.queryByText("Review your bot")) nextStep();

    await waitFor(() =>
      expect(lastDraftFor("preview_manifest").avatar_file_path).toBe("C:\\pics\\me.png"),
    );
    expect(lastDraftFor("preview_manifest").builtin_avatar).toBeUndefined();
  });
});

describe("CreateWizard — step 2: prompt", () => {
  /** Basic → Prompt, and wait for the prefilled default to land. */
  async function goToPrompt() {
    renderWizard();
    await fillBasics();
    fireEvent.click(next());
    await waitFor(() =>
      expect((screen.getByLabelText("System prompt") as HTMLTextAreaElement).value).toBe(
        DEFAULT_PROMPT,
      ),
    );
    return screen.getByLabelText("System prompt") as HTMLTextAreaElement;
  }

  it("prefills the default the backend generates", async () => {
    await goToPrompt();
    // The template interpolates step 1 — a blank description is sent as
    // absent so Rust applies its own "{name} agent" fallback.
    const args = invoke.mock.calls.find((c) => c[0] === "default_system_prompt")?.[1];
    expect(args).toEqual({ name: "Agent", description: null });
  });

  it("keeps the user's edit when the step is revisited", async () => {
    const box = await goToPrompt();
    fireEvent.change(box, { target: { value: "You are a pirate." } });
    fireEvent.click(back());
    fireEvent.click(next());
    // The late/again prefill must not overwrite what the author wrote.
    expect((screen.getByLabelText("System prompt") as HTMLTextAreaElement).value).toBe(
      "You are a pirate.",
    );

    while (!screen.queryByText("Review your bot")) nextStep();
    await waitFor(() =>
      expect(lastDraftFor("preview_manifest").system_prompt).toBe("You are a pirate."),
    );
  });

  it("sends no prompt at all when the user empties it", async () => {
    const box = await goToPrompt();
    fireEvent.change(box, { target: { value: "   " } });
    while (!screen.queryByText("Review your bot")) nextStep();
    await waitFor(() => expect(lastDraftFor("preview_manifest").agent_id).toBe("com.example.agent"));
    // Absent, not "": `create_agent` writes its own default for a blank prompt.
    expect(lastDraftFor("preview_manifest").system_prompt).toBeUndefined();
  });
});

describe("CreateWizard — step 3: [config] defaults", () => {
  it("sends no config table when every field is left empty", async () => {
    renderWizard();
    await fillBasics();
    nextStep();
    expect(screen.getByText(/Defaults this package suggests/)).toBeTruthy();
    nextStep();
    while (!screen.queryByText("Review your bot")) nextStep();

    await waitFor(() => expect("config" in lastDraftFor("preview_manifest")).toBe(false));
  });

  it("sends only the fields the author filled", async () => {
    renderWizard();
    await fillBasics();
    nextStep();
    fireEvent.change(screen.getByLabelText("Temperature"), { target: { value: "0.5" } });
    fireEvent.change(screen.getByLabelText("Context window"), { target: { value: "128000" } });
    nextStep();
    while (!screen.queryByText("Review your bot")) nextStep();

    await waitFor(() =>
      expect(lastDraftFor("preview_manifest").config).toEqual({
        temperature: 0.5,
        context_window: 128000,
      }),
    );
  });

  it("blocks the step on an out-of-range value", async () => {
    renderWizard();
    await fillBasics();
    nextStep();
    fireEvent.change(screen.getByLabelText("Temperature"), { target: { value: "5" } });
    // Step-level issue text is visible next to the field, not in a dialog.
    expect(screen.getAllByText(/outside its allowed range/).length).toBeGreaterThan(0);
    // And the wizard refuses to leave the step — saying why, once.
    nextStep();
    expect(screen.getByText(/error\(s\) - cannot create/)).toBeTruthy();
    expect(screen.getByLabelText("Temperature")).toBeTruthy();
  });
});

describe("CreateWizard — step 3: tools and MCP", () => {
  it("declares a builtin tool and both MCP forms", async () => {
    renderWizard();
    await fillBasics();
    nextStep();
    nextStep();

    fireEvent.click(screen.getByLabelText("bash"));
    fireEvent.click(screen.getByLabelText("pm"));
    await waitFor(() => expect(screen.getByLabelText("Brave Search")).toBeTruthy());
    fireEvent.click(screen.getByLabelText("Brave Search"));

    nextStep();
    while (!screen.queryByText("Review your bot")) nextStep();

    await waitFor(() => {
      const draft = lastDraftFor("preview_manifest");
      expect(draft.tools).toEqual(["bash"]);
      expect(draft.mcp_servers).toEqual([
        { hosted: "pm", required_secrets: [], tools: [], required: false },
        // `required_secrets` is the preset's fact, copied from the registry.
        { preset: "brave-search", required_secrets: ["BRAVE_API_KEY"], tools: [], required: false },
      ]);
    });
  });

  it("records the author's why and the required flag on the pick", async () => {
    renderWizard();
    await fillBasics();
    nextStep();
    nextStep();
    await waitFor(() => expect(screen.getByLabelText("Brave Search")).toBeTruthy());
    fireEvent.click(screen.getByLabelText("Brave Search"));

    const why = screen.getByLabelText("Why this bot needs it brave-search");
    fireEvent.change(why, { target: { value: "fresh docs" } });
    fireEvent.click(screen.getByRole("switch", { name: "Required" }));

    nextStep();
    while (!screen.queryByText("Review your bot")) nextStep();

    await waitFor(() =>
      expect(lastDraftFor("preview_manifest").mcp_servers).toEqual([
        {
          preset: "brave-search",
          required_secrets: ["BRAVE_API_KEY"],
          tools: [],
          required: true,
          why: "fresh docs",
        },
      ]),
    );
  });

  it("names every selected server next to its own required switch", async () => {
    renderWizard();
    await fillBasics();
    nextStep();
    nextStep();
    await waitFor(() => expect(screen.getByLabelText("Brave Search")).toBeTruthy());
    fireEvent.click(screen.getByLabelText("Brave Search"));
    fireEvent.click(screen.getByLabelText("pm"));

    // The name is on the row, so the row is self-describing.
    const selected = screen.getByText(/^Selected \(2\)$/).parentElement as HTMLElement;
    expect(selected.textContent).toContain("Brave Search");
    expect(selected.textContent).toContain("brave-search");
    expect(selected.textContent).toContain("Tasks and project data");
    expect(selected.textContent).toContain("(pm)");

    // A labelled Switch stretches to `w-full` (the iOS row layout), which
    // squeezed the name out of the row — the author could not tell which
    // switch belonged to which server. The switch must not claim the row.
    for (const sw of screen.getAllByRole("switch", { name: "Required" })) {
      const label = sw.closest("label");
      expect(label?.className ?? "").not.toContain("w-full");
    }
  });

  it("keeps authoring usable when the preset registry is unreachable", async () => {
    fetchMcpPresets.mockRejectedValue(new Error("gateway down"));
    renderWizard();
    await fillBasics();
    nextStep();
    nextStep();
    // The failure is reported in place of the preset list, without a dialog.
    await waitFor(() => expect(screen.getByText("gateway down")).toBeTruthy());
    // Platform-hosted servers need no catalog, so the step still works.
    expect(screen.getByLabelText("pm")).toBeTruthy();
  });

  it("expands a hosted pick into per-tool switches and carries the whitelist", async () => {
    renderWizard();
    await fillBasics();
    nextStep();
    nextStep();
    fireEvent.click(screen.getByLabelText("pm"));

    // Second level: the pick card is expandable, and expanding probes the
    // server's live `tools/list` (same contract as the Tools panel).
    fireEvent.click(screen.getByRole("button", { name: "pm tools" }));
    await waitFor(() =>
      expect(screen.getByRole("switch", { name: "pm_claim_task" })).toBeTruthy(),
    );
    // Default permission: everything on, nothing written to the manifest.
    expect((screen.getByRole("switch", { name: "pm_claim_task" }) as HTMLInputElement).checked).toBe(true);

    fireEvent.click(screen.getByRole("switch", { name: "pm_claim_task" }));

    nextStep();
    while (!screen.queryByText("Review your bot")) nextStep();

    await waitFor(() => {
      const servers = lastDraftFor("preview_manifest").mcp_servers as Record<string, unknown>[];
      expect(servers[0]).toEqual({
        hosted: "pm",
        required_secrets: [],
        // The whitelist is the advertised list minus the flipped-off tool,
        // in the server's own order.
        tools: ["pm_list_projects", "pm_create_task"],
        required: false,
      });
    });
  });

  it("refuses the last enabled switch (an empty whitelist would mean all-on)", async () => {
    renderWizard();
    await fillBasics();
    nextStep();
    nextStep();
    fireEvent.click(screen.getByLabelText("pm"));
    fireEvent.click(screen.getByRole("button", { name: "pm tools" }));
    await waitFor(() =>
      expect(screen.getByRole("switch", { name: "pm_claim_task" })).toBeTruthy(),
    );

    fireEvent.click(screen.getByRole("switch", { name: "pm_list_projects" }));
    fireEvent.click(screen.getByRole("switch", { name: "pm_create_task" }));

    const last = screen.getByRole("switch", { name: "pm_claim_task" }) as HTMLInputElement;
    expect(last.checked).toBe(true);
    expect(last.disabled).toBe(true);
    // And flipping the two back on re-enables it.
    fireEvent.click(screen.getByRole("switch", { name: "pm_list_projects" }));
    expect((screen.getByRole("switch", { name: "pm_claim_task" }) as HTMLInputElement).disabled).toBe(false);
  });

  it("falls back to all-enabled default when the probe fails, and still creates", async () => {
    fetchHostedMcpTools.mockRejectedValue(new Error("gateway down"));
    renderWizard();
    await fillBasics();
    nextStep();
    nextStep();
    fireEvent.click(screen.getByLabelText("pm"));
    fireEvent.click(screen.getByRole("button", { name: "pm tools" }));

    // The failure is explained, not thrown — and the pick stays at "no
    // opinion", so the draft must not carry a guessed whitelist.
    await waitFor(() => expect(screen.getByText(/Tool list unavailable/)).toBeTruthy());
    nextStep();
    while (!screen.queryByText("Review your bot")) nextStep();
    await waitFor(() =>
      expect((lastDraftFor("preview_manifest").mcp_servers as Record<string, unknown>[])[0].tools).toEqual([]),
    );
  });

  it("retries a failed probe on re-expand and shows the list once it succeeds", async () => {
    // A sticky failure flag used to keep rendering "unavailable" even after a
    // successful retry, which reads as "the wizard cannot show tools for this
    // server" forever.
    fetchHostedMcpTools
      .mockRejectedValueOnce(new Error("gateway down"))
      .mockResolvedValueOnce(PM_TOOLS);
    renderWizard();
    await fillBasics();
    nextStep();
    nextStep();
    fireEvent.click(screen.getByLabelText("pm"));

    const header = () => screen.getByRole("button", { name: "pm tools" });
    fireEvent.click(header());
    await waitFor(() => expect(screen.getByText(/Tool list unavailable/)).toBeTruthy());

    // Collapse, expand again -> second attempt succeeds.
    fireEvent.click(header());
    fireEvent.click(header());
    await waitFor(() =>
      expect(screen.getByRole("switch", { name: "pm_claim_task" })).toBeTruthy(),
    );
    expect(screen.queryByText(/Tool list unavailable/)).toBeNull();
  });

  it("does not offer a second level for presets (their server is not connected)", async () => {
    renderWizard();
    await fillBasics();
    nextStep();
    nextStep();
    await waitFor(() => expect(screen.getByLabelText("Brave Search")).toBeTruthy());
    fireEvent.click(screen.getByLabelText("Brave Search"));

    expect(screen.queryByRole("button", { name: "brave-search tools" })).toBeNull();
  });
});

describe("CreateWizard — step 3: builtin tool defaults", () => {
  /** A catalog the way `acowork-core` now ships it: `default_enabled` per tool. */
  const CATALOG_WITH_DEFAULTS = [
    { name: "file_write", description: "Create or overwrite files", default_enabled: true },
    { name: "file_read", description: "Read a file", default_enabled: false },
    { name: "todo_write", description: "Maintain a todo list", default_enabled: true },
  ];

  it("pre-selects the platform defaults and declares them in the draft", async () => {
    // ADR-029 keeps the Runtime opt-in: a tool the wizard does not select is
    // disabled in the new agent, so "pre-selected" has to reach `[[tools]]`.
    wireInvoke({ list_builtin_tools: () => CATALOG_WITH_DEFAULTS });
    renderWizard();
    await fillBasics();
    nextStep();
    nextStep();

    await waitFor(() =>
      expect((screen.getByLabelText("file_write") as HTMLInputElement).checked).toBe(true),
    );
    expect((screen.getByLabelText("todo_write") as HTMLInputElement).checked).toBe(true);
    expect((screen.getByLabelText("file_read") as HTMLInputElement).checked).toBe(false);

    // Deselecting a default is still allowed and wins.
    fireEvent.click(screen.getByLabelText("todo_write"));

    nextStep();
    while (!screen.queryByText("Review your bot")) nextStep();
    await waitFor(() => expect(lastDraftFor("preview_manifest").tools).toEqual(["file_write"]));
  });

  it("starts from an empty selection when the catalog carries no defaults", async () => {
    // A backend that predates the flag must not make the wizard invent a list.
    renderWizard();
    await fillBasics();
    nextStep();
    nextStep();
    await waitFor(() => expect(screen.getByLabelText("bash")).toBeTruthy());

    expect((screen.getByLabelText("bash") as HTMLInputElement).checked).toBe(false);
    expect((screen.getByLabelText("file_read") as HTMLInputElement).checked).toBe(false);
  });
});

describe("CreateWizard — step 4: skills and capabilities", () => {
  it("says why the step is blocked when a skill ZIP fails to parse", async () => {
    // A ZIP that cannot be parsed must not be carried into the manifest, so
    // it blocks the step — and the block has to be *explained*, like every
    // other gate. The row carries the raw parser error; the step-level
    // list carries the reason the wizard refuses to move on.
    wireInvoke({
      parse_skill_zip_preview: () => {
        throw new Error("not a valid zip");
      },
    });
    renderWizard();
    await fillBasics();
    nextStep();
    nextStep();
    nextStep();

    const file = new File([new Uint8Array([1, 2, 3])], "req.zip", { type: "application/zip" });
    fireEvent.change(document.querySelector('input[type="file"]') as HTMLInputElement, {
      target: { files: [file] },
    });
    await waitFor(() => expect(screen.getByText(/not a valid zip/)).toBeTruthy());

    // Quiet until the user tries to leave the step.
    expect(screen.queryByText(/still parsing, or failed to parse/)).toBeNull();

    nextStep();
    // The reason is spelled out, and the wizard stays put.
    expect(screen.getByText(/still parsing, or failed to parse/)).toBeTruthy();
    expect(
      screen.getByLabelText("Click or drop .zip files (containing a SKILL.md)"),
    ).toBeTruthy();

    // Removing the broken row clears the block.
    fireEvent.click(screen.getByLabelText("Remove skill"));
    expect(screen.queryByText(/still parsing, or failed to parse/)).toBeNull();
  });

  it("does not turn an uploaded skill into a capability (the old 1:1 bug)", async () => {
    renderWizard();
    await fillBasics();
    nextStep();
    nextStep();
    nextStep();

    const file = new File([new Uint8Array([1, 2, 3])], "req.zip", { type: "application/zip" });
    fireEvent.change(document.querySelector('input[type="file"]') as HTMLInputElement, {
      target: { files: [file] },
    });
    await waitFor(() => expect(screen.getByText("requirements-analysis")).toBeTruthy());

    nextStep();
    while (!screen.queryByText("Review your bot")) nextStep();

    await waitFor(() => {
      const draft = lastDraftFor("preview_manifest");
      expect(draft.capabilities).toEqual([]);
      // The ZIP bytes travel with the draft, positionally matched to the skill.
      expect(draft.skill_files).toEqual([[1, 2, 3]]);
    });
  });

  it("links a capability to the skills it is implemented by", async () => {
    renderWizard();
    await fillBasics();
    nextStep();
    nextStep();
    nextStep();

    const file = new File([new Uint8Array([1])], "req.zip", { type: "application/zip" });
    fireEvent.change(document.querySelector('input[type="file"]') as HTMLInputElement, {
      target: { files: [file] },
    });
    await waitFor(() => expect(screen.getByText("requirements-analysis")).toBeTruthy());

    fireEvent.click(screen.getByRole("button", { name: "Add action" }));
    fireEvent.change(screen.getByLabelText("Action name"), {
      target: { value: "requirements_analysis" },
    });
    fireEvent.change(screen.getByLabelText("Description"), {
      target: { value: "Analyze requirements" },
    });
    fireEvent.click(screen.getByRole("button", { name: "requirements-analysis" }));

    nextStep();
    while (!screen.queryByText("Review your bot")) nextStep();

    await waitFor(() =>
      expect(lastDraftFor("preview_manifest").capabilities).toEqual([
        {
          action: "requirements_analysis",
          description: "Analyze requirements",
          skills: ["requirements-analysis"],
        },
      ]),
    );
  });

  it("blocks on a malformed action name and on bad JSON", async () => {
    renderWizard();
    await fillBasics();
    nextStep();
    nextStep();
    nextStep();

    fireEvent.click(screen.getByRole("button", { name: "Add action" }));
    fireEvent.change(screen.getByLabelText("Action name"), { target: { value: "Bad-Action" } });
    // Quiet until the user tries to leave the step.
    expect(screen.queryByText(/must match \[a-z0-9_\]/)).toBeNull();
    nextStep();
    expect(screen.getByText(/must match \[a-z0-9_\]/)).toBeTruthy();
    // Still on the skills step.
    expect(screen.getByLabelText("Action name")).toBeTruthy();

    fireEvent.change(screen.getByLabelText("Action name"), { target: { value: "ok_action" } });
    // The list goes away as soon as the field is fixed.
    expect(screen.queryByText(/must match \[a-z0-9_\]/)).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Input / output schema (JSON)" }));
    fireEvent.change(screen.getByLabelText("Input schema"), { target: { value: "{oops" } });
    // The list stays armed after the first attempt, so it reports live.
    expect(screen.getAllByText(/not valid JSON/).length).toBeGreaterThan(0);
    nextStep();
    expect(screen.getByLabelText("Input schema")).toBeTruthy();
  });

  it("warns about a skill dependency nothing declares, without blocking", async () => {
    renderWizard();
    await fillBasics();
    nextStep();
    nextStep();
    nextStep();

    const file = new File([new Uint8Array([1])], "req.zip", { type: "application/zip" });
    fireEvent.change(document.querySelector('input[type="file"]') as HTMLInputElement, {
      target: { files: [file] },
    });

    // The row names the dependency and says it is undeclared...
    await waitFor(() => expect(screen.getByText(/Requires: file_read/)).toBeTruthy());
    expect(screen.getByText(/not declared in tools\/MCP/)).toBeTruthy();
    // ...and the step still lets the user through.
    expect((next() as HTMLButtonElement).disabled).toBe(false);
  });
});

describe("CreateWizard — preview and create", () => {
  /** `configure` runs on step 1, i.e. while the identity fields exist. */
  async function goToPreview(configure?: () => Promise<void> | void) {
    renderWizard();
    await fillBasics();
    if (configure) await configure();
    // basic → prompt (prefilled, no gate) → config → tools → skills → specialists → preview
    nextStep();
    nextStep();
    nextStep();
    nextStep();
    nextStep();
    await waitFor(() => expect(screen.getByText("Review your bot")).toBeTruthy());
    await waitFor(() => expect(invoke.mock.calls.some((c) => c[0] === "preview_manifest")).toBe(true));
  }

  it("renders the TOML returned by the backend, not a client-built string", async () => {
    wireInvoke({
      preview_manifest: () => ({
        toml: '[config]\ntemperature = 0.5',
        errors: [],
        warnings: [],
      }),
    });
    await goToPreview();
    expect(screen.getByText(/temperature = 0.5/)).toBeTruthy();
  });

  it("shows warnings as non-blocking hints", async () => {
    wireInvoke({
      preview_manifest: () => ({
        toml: 'agent_id = "com.example.agent"',
        errors: [],
        warnings: ["skill `s` depends on `x`, which is not declared"],
      }),
    });
    await goToPreview();
    expect(screen.getByText(/1 hint\(s\)/)).toBeTruthy();
    expect((screen.getByRole("button", { name: "Create Bot" }) as HTMLButtonElement).disabled).toBe(
      false,
    );
  });

  it("disables create when the backend refuses the draft", async () => {
    wireInvoke({
      preview_manifest: () => {
        throw new Error("duplicate capability `x`");
      },
    });
    await goToPreview();
    expect(screen.getByText(/duplicate capability/)).toBeTruthy();
    expect((screen.getByRole("button", { name: "Create Bot" }) as HTMLButtonElement).disabled).toBe(
      true,
    );
  });

  it("sends create_agent exactly the draft it previewed", async () => {
    await goToPreview(async () => {
      fireEvent.change(screen.getByLabelText("Labels"), { target: { value: "agile" } });
      fireEvent.keyDown(screen.getByLabelText("Labels"), { key: "Enter" });
    });

    const previewDraft = lastDraftFor("preview_manifest");
    fireEvent.click(screen.getByRole("button", { name: "Create Bot" }));
    await waitFor(() => expect(onCreated).toHaveBeenCalledWith("com.example.agent"));

    // Same object, field for field: preview and create cannot drift.
    expect(lastDraftFor("create_agent")).toEqual(previewDraft);
    const call = invoke.mock.calls.filter((c) => c[0] === "create_agent").at(-1);
    expect((call?.[1] as { nodeId: string }).nodeId).toBe("n1");
    expect(lastDraftFor("create_agent").labels).toEqual(["agile"]);
  });

  it("surfaces a create failure inside the dialog instead of closing it", async () => {
    await goToPreview();
    wireInvoke({
      create_agent: () => {
        throw new Error("gateway rejected the package");
      },
      preview_manifest: () => ({ toml: "x", errors: [], warnings: [] }),
    });
    fireEvent.click(screen.getByRole("button", { name: "Create Bot" }));
    await waitFor(() => expect(screen.getByText(/gateway rejected the package/)).toBeTruthy());
    expect(onCreated).not.toHaveBeenCalled();
  });
});

describe("CreateWizard — target node", () => {
  it("shows the single usable node as plain text (no dropdown)", () => {
    renderWizard();
    expect(screen.getByText("Install to")).toBeTruthy();
    expect(screen.getByText("Workstation")).toBeTruthy();
    expect(screen.queryByRole("combobox", { name: "Install to" })).toBeNull();
  });

  it("shows a dropdown when more than one usable node exists", async () => {
    useAgentStore.setState({
      nodes: [node("n1", "Workstation"), node("n2", "Laptop")],
    });
    renderWizard("n2");
    const select = screen.getByRole("combobox", { name: "Install to" }) as HTMLSelectElement;
    expect(select.value).toBe("n2");
    fireEvent.change(select, { target: { value: "n1" } });
    expect(select.value).toBe("n1");
  });

  it("disables Create when no usable node is available", async () => {
    useAgentStore.setState({ nodes: [] });
    await goToPreviewViaBasics();
    expect((screen.getByRole("button", { name: "Create Bot" }) as HTMLButtonElement).disabled).toBe(
      true,
    );
  });
});

/** Shared path to preview for target-node tests (basics only). */
async function goToPreviewViaBasics() {
  renderWizard(null);
  await fillBasics();
  nextStep();
  nextStep();
  nextStep();
  nextStep();
  nextStep();
  await waitFor(() => expect(screen.getByText("Review your bot")).toBeTruthy());
}

describe("CreateWizard — reset", () => {
  it("clears the draft when reopened", async () => {
    const { rerender } = renderWizard();
    await fillBasics();
    fireEvent.change(screen.getByLabelText("Labels"), { target: { value: "agile" } });
    fireEvent.keyDown(screen.getByLabelText("Labels"), { key: "Enter" });
    expect(screen.getByRole("button", { name: "Remove label agile" })).toBeTruthy();

    rerender(<CreateWizard open={false} initialNodeId="n1" onCreated={onCreated} onClose={onClose} />);
    rerender(<CreateWizard open initialNodeId="n1" onCreated={onCreated} onClose={onClose} />);

    expect((screen.getByLabelText("Bot ID") as HTMLInputElement).value).toBe("");
    expect(screen.queryByRole("button", { name: "Remove label agile" })).toBeNull();
    // Back on step 1, not wherever the closed dialog was.
    expect(within(document.body).getByText("Basic")).toBeTruthy();
  });
});