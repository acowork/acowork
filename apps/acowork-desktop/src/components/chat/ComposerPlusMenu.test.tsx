// @vitest-environment jsdom
/**
 * The composer `+` menu — what only this component can get wrong.
 *
 * The switch *semantics* (narrow-never-widen, deny bookkeeping) live in
 * `lib/toolInventory.ts` and are pinned there; the persistence contract lives
 * in `stores/toolPolicyStore.ts`. This file pins the navigation and the wiring:
 * the level-1 entries, drill-down into a server's tools, the attachment row * handing off to the picker, and a switch reaching the store.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("../../lib/logger", () => ({
  log: { warn: vi.fn(), debug: vi.fn(), info: vi.fn(), error: vi.fn() },
  setLevel: vi.fn(),
  getLevel: vi.fn(),
}));
// The skill level is another extracted component with its own store; keep this
// test to the menu shell.
vi.mock("../skills/SkillMenuList", () => ({
  SkillMenuList: ({ onDone }: { onDone?: () => void }) => (
    <div>
      <span>skill-list</span>
      <button type="button" onClick={() => onDone?.()}>
        pick-skill
      </button>
    </div>
  ),
}));

import { ComposerPlusMenu } from "./ComposerPlusMenu";
import { CircularProgressIcon } from "./CircularProgressIcon";
import { useToolPolicyStore } from "../../stores/toolPolicyStore";
import { useAgentStore } from "../../stores/agentStore";
import { useChatStore } from "../../stores/chatStore";

const TOOLS = {
  tools: [
    { name: "read_file", enabled: true },
    { name: "shell", enabled: false },
  ],
  mcp_servers_defs: [
    { name: "playwright", transport: "stdio", command: "npx", args: [], active: true },
  ],
};

// The real `GET /mcp-tools` envelope: `{ agent_id, servers }`. A stub that
// returns the bare `servers` map here matches the old, wrong reader and lets
// the "no tool drill-down" bug pass its own component test.
const MCP_TOOLS = {
  agent_id: "agent-1",
  servers: { playwright: [{ name: "navigate", enabled: true }] },
};

function stubFetch(putStatus = 200) {
  const puts: unknown[] = [];
  vi.stubGlobal(
    "fetch",
    vi.fn((url: string, init?: RequestInit) => {
      const ok = (payload: unknown) =>
        Promise.resolve({ ok: true, status: 200, json: () => Promise.resolve(payload) });
      if (url.endsWith("/agents/agent-1/tools")) return ok(TOOLS);
      if (url.endsWith("/agents/agent-1/mcp-tools")) return ok(MCP_TOOLS);
      if (url.endsWith("/agents/agent-1/config"))
        return ok({ config: { shell_approval_threshold: "low" } });
      if (url.includes("/sessions/s-1/config")) {
        if (init?.method === "PUT") {
          puts.push(JSON.parse(String(init.body)));
          return Promise.resolve({
            ok: putStatus === 200,
            status: putStatus,
            json: () => Promise.resolve(JSON.parse(String(init.body))),
          });
        }
        return ok({ shell_approval_threshold: null });
      }
      if (url.includes("/sessions/s-1/tool-policy")) {
        if (init?.method === "PUT") {
          puts.push(JSON.parse(String(init.body)));
          return Promise.resolve({
            ok: putStatus === 200,
            status: putStatus,
            json: () => Promise.resolve(JSON.parse(String(init.body))),
          });
        }
        return ok({ tool_policy: null });
      }
      return ok({});
    }),
  );
  return puts;
}

function renderMenu(onPickAttachments = vi.fn()) {
  render(
    <ComposerPlusMenu readOnly={false} onPickAttachments={onPickAttachments} />,
  );
  fireEvent.click(screen.getByLabelText("chatPanel.plusMenu"));
  return onPickAttachments;
}

describe("ComposerPlusMenu", () => {
  beforeEach(() => {
    // Real stores, seeded: the menu reads the agent / active session from them
    // and `useAgentStore()` is called without a selector, which a call-through
    // mock cannot satisfy.
    useAgentStore.setState({ selectedAgentId: "agent-1" });
    useChatStore.setState({
      agentStates: { "agent-1": { activeSessionId: "s-1" } },
    } as never);
    useToolPolicyStore.setState({
      inventory: {},
      inventoryLoading: {},
      inventoryError: {},
      policies: {},
      inFlight: {},
    });
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("opens on the level-1 entries", () => {
    stubFetch();
    renderMenu();
    expect(screen.getByText("chatPanel.plusSkills")).toBeTruthy();
    expect(screen.getByText("chatPanel.plusMcp")).toBeTruthy();
    expect(screen.getByText("chatPanel.plusBuiltinTools")).toBeTruthy();
    expect(screen.getByText("chatPanel.plusAttachments")).toBeTruthy();
    // Screenshot is opt-in via `onPickScreenshot` — absent by default.
    expect(screen.queryByText("chatPanel.plusScreenshot")).toBeNull();
  });

  it("offers screenshot when onPickScreenshot is supplied", () => {
    stubFetch();
    const onPickScreenshot = vi.fn();
    render(
      <ComposerPlusMenu
        readOnly={false}
        onPickAttachments={vi.fn()}
        onPickScreenshot={onPickScreenshot}
      />,
    );
    fireEvent.click(screen.getByLabelText("chatPanel.plusMenu"));
    const row = screen.getByText("chatPanel.plusScreenshot").closest("button")!;
    fireEvent.click(row);
    expect(onPickScreenshot).toHaveBeenCalledTimes(1);
    // Menu closes after the row acts.
    expect(screen.queryByText("chatPanel.plusAttachments")).toBeNull();
  });

  it("scope=message keeps only the content rows", () => {
    stubFetch();
    render(
      <ComposerPlusMenu
        scope="message"
        readOnly={false}
        onPickAttachments={vi.fn()}
        onPickScreenshot={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByLabelText("chatPanel.plusMenu"));
    // A group turn carries no execution config: no layer to switch, so no row
    // that would pretend there is one.
    expect(screen.queryByText("chatPanel.plusSkills")).toBeNull();
    expect(screen.queryByText("chatPanel.plusMcp")).toBeNull();
    expect(screen.queryByText("chatPanel.plusBuiltinTools")).toBeNull();
    expect(screen.queryByText("agentSetup.shellCommandApproval")).toBeNull();
    expect(screen.getByText("chatPanel.plusAttachments")).toBeTruthy();
    expect(screen.getByText("chatPanel.plusScreenshot")).toBeTruthy();
  });

  it("hides unsupported Host surfaces from external Profile capabilities", () => {
    stubFetch();
    render(
      <ComposerPlusMenu
        readOnly={false}
        onPickAttachments={vi.fn()}
        onPickScreenshot={vi.fn()}
        surfaces={{
          skills: false,
          mcp: false,
          builtinTools: false,
          shellApproval: true,
          attachments: false,
          usage: true,
          schedules: false,
          hostLlm: false,
          promptsSkills: false,
        }}
      />,
    );
    fireEvent.click(screen.getByLabelText("chatPanel.plusMenu"));
    expect(screen.queryByText("chatPanel.plusSkills")).toBeNull();
    expect(screen.queryByText("chatPanel.plusMcp")).toBeNull();
    expect(screen.queryByText("chatPanel.plusBuiltinTools")).toBeNull();
    expect(screen.queryByText("chatPanel.plusAttachments")).toBeNull();
    expect(screen.queryByText("chatPanel.plusScreenshot")).toBeNull();
    expect(screen.getByText("agentSetup.shellCommandApproval")).toBeTruthy();
  });

  it("offers the new-session row only when the caller supplies it", () => {
    stubFetch();
    renderMenu();
    // No `onCreateSession` → the row is not rendered at all.
    expect(screen.queryByText("chatPanel.plusNewSession")).toBeNull();
  });

  it("creates a session from the new-session row and closes", () => {
    stubFetch();
    const onCreateSession = vi.fn();
    render(
      <ComposerPlusMenu
        readOnly={false}
        onPickAttachments={vi.fn()}
        onCreateSession={onCreateSession}
      />,
    );
    fireEvent.click(screen.getByLabelText("chatPanel.plusMenu"));
    const row = screen.getByText("chatPanel.plusNewSession").closest("button")!;
    // The row acts immediately, so it must NOT promise a submenu — and it says
    // what a click does, the way the visibility row says "click to toggle".
    expect(row.querySelector(".lucide-chevron-right")).toBeNull();
    expect(row.textContent).toContain("chatPanel.plusNewSessionHint");
    fireEvent.click(row);
    expect(onCreateSession).toHaveBeenCalledTimes(1);
    expect(screen.queryByText("chatPanel.plusSkills")).toBeNull();
  });

  it("draws the submenu chevron only on rows that drill down", () => {
    stubFetch();
    renderMenu();
    const chevronIn = (label: string) =>
      screen.getByText(label).closest("button")!.querySelector(".lucide-chevron-right");
    // Skills / MCP / Builtin tools open a sub-view.
    expect(chevronIn("chatPanel.plusSkills")).not.toBeNull();
    expect(chevronIn("chatPanel.plusMcp")).not.toBeNull();
    expect(chevronIn("chatPanel.plusBuiltinTools")).not.toBeNull();
    // Attachments opens a picker — no submenu behind it.
    expect(chevronIn("chatPanel.plusAttachments")).toBeNull();
  });

  it("hands attachments off to the picker and closes", () => {
    stubFetch();
    const onPick = renderMenu();
    fireEvent.click(screen.getByText("chatPanel.plusAttachments"));
    expect(onPick).toHaveBeenCalledTimes(1);
    expect(screen.queryByText("chatPanel.plusSkills")).toBeNull();
  });

  /**
   * Shell command approval is the one session setting the `+` menu carries: the
   * four thresholds are the same four the Bot Setup panel's Session tab offers,
   * and a pick must reach `PUT /sessions/{sid}/config` — the session override,
   * not the agent default.
   */
  it("shows the agent's setting until the session picks its own", async () => {
    const puts = stubFetch();
    renderMenu();
    fireEvent.click(screen.getByText("agentSetup.shellCommandApproval"));
    // No session override → the agent's `low` is the selected row, not an
    // empty "inherit" line the user has to go read the Setup panel for.
    const low = await screen.findByRole("menuitemradio", {
      name: /agentSetup.approvalLow/,
    });
    expect(low.getAttribute("aria-checked")).toBe("true");
    fireEvent.click(
      screen.getByRole("menuitemradio", { name: /agentSetup.approvalMedium/ }),
    );
    await waitFor(() => expect(puts.length).toBe(1));
    expect(puts[0]).toEqual({ shell_approval_threshold: "medium" });
  });

  /**
   * The failure mode the "show the effective value" redesign invites: if the
   * session read fails, the menu must not fall back to rendering `high` (or the
   * agent's value) as if it were what the run enforces.
   */
  it("reports a failed read instead of guessing the threshold", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string) => {
        if (url.includes("/sessions/s-1/config")) {
          return Promise.resolve({
            ok: false,
            status: 500,
            text: () => Promise.resolve("runtime is restarting"),
            json: () => Promise.resolve({ error: "runtime is restarting" }),
          });
        }
        return Promise.resolve({
          ok: true,
          status: 200,
          json: () => Promise.resolve({ config: { shell_approval_threshold: "low" } }),
        });
      }),
    );
    renderMenu();
    fireEvent.click(screen.getByText("agentSetup.shellCommandApproval"));
    expect(await screen.findByText(/runtime is restarting/)).toBeTruthy();
    expect(
      screen.queryAllByRole("menuitemradio").filter(
        (r) => r.getAttribute("aria-checked") === "true",
      ),
    ).toHaveLength(0);
  });

  it("drills into skills and closes on a pick", () => {    stubFetch();
    renderMenu();
    fireEvent.click(screen.getByText("chatPanel.plusSkills"));
    fireEvent.click(screen.getByText("pick-skill"));
    expect(screen.queryByText("skill-list")).toBeNull();
  });

  it("switches a builtin tool off through the store", async () => {
    const puts = stubFetch();
    renderMenu();
    fireEvent.click(screen.getByText("chatPanel.plusBuiltinTools"));

    // `read_file` is agent-enabled, `shell` is not.
    const switches = await screen.findAllByRole("switch");
    expect(switches).toHaveLength(2);
    expect((switches[0] as HTMLInputElement).checked).toBe(true);
    expect((switches[1] as HTMLInputElement).disabled).toBe(true);

    fireEvent.click(switches[0]);
    await waitFor(() => expect(puts).toHaveLength(1));
    expect(puts[0]).toEqual({
      tool_policy: {
        disabled_builtin_tools: ["read_file"],
        disabled_mcp_servers: [],
        // The wire shape is Rust's `BTreeMap`, not the UI's identity list.
        disabled_mcp_tools: {},
      },
    });
  });

  it("holds the switches until the session policy has been read", async () => {
    // A GET that never settles: the read is in flight for the whole test.
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string) => {
        const ok = (payload: unknown) =>
          Promise.resolve({ ok: true, status: 200, json: () => Promise.resolve(payload) });
        if (url.endsWith("/agents/agent-1/tools")) return ok(TOOLS);
        if (url.endsWith("/agents/agent-1/mcp-tools")) return ok(MCP_TOOLS);
        if (url.includes("/tool-policy")) return new Promise(() => {});
        return ok({});
      }),
    );
    renderMenu();
    fireEvent.click(screen.getByText("chatPanel.plusBuiltinTools"));

    const switches = await screen.findAllByRole("switch");
    // Every switch is held and the reason is on screen: a toggle would be a
    // whole-policy PUT computed from a value that never arrived.
    expect(switches.every((s) => (s as HTMLInputElement).disabled)).toBe(true);
    expect(screen.getByText("chatPanel.plusLoading")).toBeTruthy();
  });

  it("writes the AGENT layer when the surface asks for it", async () => {
    // A Chat surface has no session tool layer: its `+` menu is the settings
    // panel's own switches. The write must therefore land on the agent
    // endpoints, and a row the agent disabled must still be operable (it IS
    // the agent switch, not a ceiling someone above set).
    const agentPuts: { url: string; body: unknown }[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string, init?: RequestInit) => {
        const ok = (payload: unknown) =>
          Promise.resolve({ ok: true, status: 200, json: () => Promise.resolve(payload) });
        if (init?.method === "PUT") {
          agentPuts.push({ url, body: JSON.parse(String(init.body)) });
          return ok({});
        }
        if (url.endsWith("/agents/agent-1/tools")) return ok(TOOLS);
        if (url.endsWith("/agents/agent-1/mcp-tools")) return ok(MCP_TOOLS);
        return ok({});
      }),
    );
    render(
      <ComposerPlusMenu
        scope="agent"
        showSkills={false}
        onPickAttachments={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByLabelText("chatPanel.plusMenu"));
    // Skills have no agent-level setting, so the row is not offered here.
    expect(screen.queryByText("chatPanel.plusSkills")).toBeNull();

    fireEvent.click(screen.getByText("chatPanel.plusBuiltinTools"));
    const switches = await screen.findAllByRole("switch");
    expect(switches.every((s) => (s as HTMLInputElement).disabled)).toBe(false);

    fireEvent.click(switches[0]); // read_file: on -> off
    await waitFor(() => expect(agentPuts).toHaveLength(1));
    expect(agentPuts[0].url).toMatch(/\/agents\/agent-1\/builtin-tools$/);
    // The full enabled set, computed from the agent's own rows: `shell` is off
    // already, `read_file` just went off, so nothing is left enabled.
    expect(agentPuts[0].body).toEqual({ builtin_tools: [] });
    // Not one session-policy write: that layer does not exist on this surface.
    expect(agentPuts.some((p) => p.url.includes("/tool-policy"))).toBe(false);
  });

  it("writes the AGENT layer for MCP too — the FULL list and the whole map", async () => {
    // Both MCP endpoints are whole-value replacements (ADR-069: no server-side
    // merge), so a flip that is applied to a narrow payload silently deletes
    // whatever it left out. This is the one assertion that stops that.
    const agentPuts: { url: string; body: unknown }[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string, init?: RequestInit) => {
        const ok = (payload: unknown) =>
          Promise.resolve({ ok: true, status: 200, json: () => Promise.resolve(payload) });
        if (init?.method === "PUT") {
          agentPuts.push({ url, body: JSON.parse(String(init.body)) });
          return ok({});
        }
        if (url.endsWith("/agents/agent-1/tools")) return ok(TOOLS);
        if (url.endsWith("/agents/agent-1/mcp-tools")) return ok(MCP_TOOLS);
        return ok({});
      }),
    );
    render(
      // `showSkills` deliberately omitted: the agent scope drops the row on its
      // own, so a caller cannot re-introduce one that writes nothing.
      <ComposerPlusMenu scope="agent" onPickAttachments={vi.fn()} />,
    );
    fireEvent.click(screen.getByLabelText("chatPanel.plusMenu"));
    expect(screen.queryByText("chatPanel.plusSkills")).toBeNull();

    // Server level: switching the one server off still sends the whole set.
    fireEvent.click(screen.getByText("chatPanel.plusMcp"));
    fireEvent.click(await screen.findByRole("switch"));
    await waitFor(() => expect(agentPuts).toHaveLength(1));
    expect(agentPuts[0].url).toMatch(/\/agents\/agent-1\/mcp-servers$/);
    expect(agentPuts[0].body).toEqual({ servers: [] });

    // Tool level: the drill-down flips one row and PUTs the map verbatim.
    fireEvent.click(screen.getByLabelText("chatPanel.plusShowTools"));
    fireEvent.click(await screen.findByRole("switch"));
    await waitFor(() => expect(agentPuts).toHaveLength(2));
    expect(agentPuts[1].url).toMatch(/\/agents\/agent-1\/mcp-tools$/);
    expect(agentPuts[1].body).toEqual({
      servers: { playwright: [{ name: "navigate", enabled: false }] },
    });
  });

  it("drills from a server into its tools", async () => {
    stubFetch();
    renderMenu();
    fireEvent.click(screen.getByText("chatPanel.plusMcp"));

    // The server row: its switch plus a drill into the tool level.
    const serverSwitch = await screen.findByRole("switch");
    expect((serverSwitch as HTMLInputElement).checked).toBe(true);

    // The drill target is the ROW, not a sub-control. This is the gesture the
    // settings panel trains users to make and the one the hover tint promises;
    // pinning the row is what keeps "clicked it, nothing happened" from
    // coming back as a passing test.
    fireEvent.click(screen.getByRole("button", { name: "chatPanel.plusShowTools" }));

    await waitFor(() => expect(screen.getByText("navigate")).toBeTruthy());
    // The server switch is gone; the tool's is the only one left.
    expect(screen.getAllByRole("switch")).toHaveLength(1);
  });

  it("flipping the server switch does not navigate into its tools", async () => {
    const puts = stubFetch();
    renderMenu();
    fireEvent.click(screen.getByText("chatPanel.plusMcp"));
    const serverSwitch = await screen.findByRole("switch");

    fireEvent.click(serverSwitch);

    // The switch owns its own click; navigation is the row's. Without the
    // stopPropagation both fire, and turning a server off also throws the user
    // into the tool list of a server they just closed.
    await waitFor(() => expect(puts.length).toBeGreaterThan(0));
    expect(screen.queryByText("navigate")).toBeNull();
  });

  it("does not offer level 2 for an agent-disabled server", async () => {
    stubFetch();
    useToolPolicyStore.setState((s) => ({
      ...s,
      inventory: {
        "agent-1": {
          agentId: "agent-1",
          builtin: [],
          mcpServers: [
            {
              name: "pm",
              agentEnabled: false,
              tools: [
                {
                  server: "pm",
                  tool: "list_tasks",
                  prefixedName: "pm__list_tasks",
                  agentEnabled: false,
                },
              ],
            },
          ],
        },
      },
    }));
    renderMenu();
    fireEvent.click(screen.getByText("chatPanel.plusMcp"));
    // Not a drill target: the box it would open holds nothing reachable.
    expect(screen.queryByRole("button", { name: "chatPanel.plusShowTools" })).toBeNull();
    // The switch is still there — the row is inert, not missing.
    expect(await screen.findByRole("switch")).toBeTruthy();
  });

  it("shows the reset affordance only when the group denies something", async () => {
    stubFetch();
    renderMenu();
    fireEvent.click(screen.getByText("chatPanel.plusBuiltinTools"));
    const reset = await screen.findByLabelText("chatPanel.followAgentDefault");
    expect((reset as HTMLButtonElement).disabled).toBe(true);

    await waitFor(() => expect(useToolPolicyStore.getState().inventory["agent-1"]).toBeTruthy());
    useToolPolicyStore.setState((s) => ({
      ...s,
      policies: {
        ...s.policies,
        "agent-1/s-1": {
          policy: {
            disabled_builtin_tools: ["read_file"],
            disabled_mcp_servers: [],
            disabled_mcp_tools: {},
          },
          loaded: true,
          loading: false,
          saving: false,
          error: null,
          revision: 0,
        },
      },
    }));
    await waitFor(() =>
      expect(
        (screen.getByLabelText("chatPanel.followAgentDefault") as HTMLButtonElement)
          .disabled,
      ).toBe(false),
    );
  });
});

/**
 * The trigger's mark sits between the usage ring and the rest of the row.
 *
 * Pinned as a *relationship*, not as a number, because both ends of the range
 * are real regressions that have already been shipped once:
 *
 *   - lucide `Plus` at the cluster's 16 → ~10.7px of ink: users read the `+`
 *     as missing ("太小了，不显眼").
 *   - the cross full-bleed to the ring's 16px / 2px stroke → the loudest glyph
 *     on the strip, which reads as abrupt ("有点大的过头了，突兀").
 *
 * So the invariant is a band, measured in ink — the span each glyph actually
 * paints — not in box size. lucide gives every glyph the same 24-unit box and
 * fills it unevenly, so two glyphs with the same box can paint very different
 * marks; box size is exactly the thing that hid the original bug.
 */
describe("ComposerPlusMenu trigger glyph", () => {
  /**
   * Width of what an SVG glyph actually paints, in CSS pixels.
   *
   * For a ring: `2 * (r + stroke/2)`. For a stroked path: the centreline
   * extent plus one cap radius at each end. Both are computed in user units
   * and then scaled by `width / viewBox-width` — without that step a lucide
   * glyph reads as full-size no matter how small it renders, which is the
   * measurement error that let the original 14px `+` look fine on paper.
   */
  function inkSpan(svg: SVGSVGElement): number {
    const viewBox = (svg.getAttribute("viewBox") ?? "0 0 24 24").split(/\s+/);
    const scale = Number(svg.getAttribute("width")) / Number(viewBox[2]);

    const circle = svg.querySelector("circle");
    if (circle) {
      const r = Number(circle.getAttribute("r"));
      const stroke = Number(circle.getAttribute("stroke-width"));
      return 2 * (r + stroke / 2) * scale;
    }

    const stroke = Number(svg.getAttribute("stroke-width"));
    const cap = svg.getAttribute("stroke-linecap") === "round" ? stroke / 2 : 0;
    // The horizontal arm is the `h` command (`M2.5 8h11`).
    const horizontal = /h([-\d.]+)/.exec(String(svg.querySelector("path")?.getAttribute("d")));
    return (Number(horizontal?.[1]) + 2 * cap) * scale;
  }

  function strokeWeight(svg: SVGSVGElement): number {
    // The weight lives on the painted shape in the ring (`<circle>` carries
    // its own stroke-width) and on the root in the cross — read whichever
    // element actually holds it rather than assuming where the author put it.
    const painted = svg.querySelector("circle, path");
    return Number(painted?.getAttribute("stroke-width") ?? svg.getAttribute("stroke-width"));
  }

  function plusGlyph(): SVGSVGElement {
    const { container } = render(
      <ComposerPlusMenu readOnly={false} onPickAttachments={vi.fn()} />,
    );
    return container.querySelector("button svg") as SVGSVGElement;
  }

  function ringGlyph(): SVGSVGElement {
    const { container } = render(<CircularProgressIcon usagePercent={50} />);
    return container.querySelector("svg") as SVGSVGElement;
  }

  it("stays quieter than the usage ring — it must not be the loudest mark on the row", () => {
    expect(inkSpan(plusGlyph())).toBeLessThan(inkSpan(ringGlyph()));
    expect(strokeWeight(plusGlyph())).toBeLessThan(strokeWeight(ringGlyph()));
  });

  it("stays loud enough to read beside the ring", () => {
    // The floor is what the shipped 14px lucide cross broke: it painted 0.58
    // of the ring's span and the button read as absent.
    expect(inkSpan(plusGlyph())).toBeGreaterThanOrEqual(0.7 * inkSpan(ringGlyph()));
  });

  it("keeps the shared icon-only button box, so the toolbar row does not move", () => {
    const { container } = render(
      <ComposerPlusMenu readOnly={false} onPickAttachments={vi.fn()} />,
    );
    // Only the glyph changed. The 28x28 click target, and with it the fold
    // engine's `[data-toolbar-btn]` measurement, must not.
    expect(container.querySelector("button")?.className).toMatch(/h-7 w-7/);
  });
});
