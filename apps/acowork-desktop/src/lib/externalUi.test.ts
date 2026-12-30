import { describe, expect, it } from "vitest";
import {
  isExternalAgent,
  isRegisteredUiProfile,
  launchVendorCliLogin,
  normalizeExternalCapabilities,
  pickExternalProfile,
  policyFromAgentMeta,
  resolveExternalUiPolicy,
  surfacesFromCapabilities,
  type ExternalProfileRow,
} from "./externalUi";

function row(partial: Partial<ExternalProfileRow> = {}): ExternalProfileRow {
  return {
    id: "hermes",
    display_name: "Hermes",
    transport: "acp",
    engine_kind: "external.hermes",
    ui_profile: "external_vendor_auth",
    track: "external",
    capabilities: {
      model_list: true,
      reasoning: true,
      cancel: true,
      compaction: true,
      turn_stream: true,
      tool_calls: true,
    },
    ui: {
      profile: "external_vendor_auth",
      show_model_picker: true,
      show_reasoning_picker: true,
      show_login_card: true,
    },
    login_hint_i18n: "external.hermes.login",
    ...partial,
  };
}

describe("externalUi", () => {
  it("registers the three design-40 profiles", () => {
    expect(isRegisteredUiProfile("external_standard")).toBe(true);
    expect(isRegisteredUiProfile("external_vendor_auth")).toBe(true);
    expect(isRegisteredUiProfile("external_provider_approval")).toBe(true);
    expect(isRegisteredUiProfile("codex_special")).toBe(false);
  });

  it("ANDs ui flags with capabilities for pickers", () => {
    const policy = resolveExternalUiPolicy(
      row({
        capabilities: {
          model_list: false,
          reasoning: true,
          cancel: true,
          compaction: false,
          turn_stream: true,
          tool_calls: true,
        },
        ui: {
          profile: "external_standard",
          show_model_picker: true,
          show_reasoning_picker: true,
          show_login_card: false,
        },
      }),
    );
    expect(policy.showModelPicker).toBe(false);
    expect(policy.showReasoningPicker).toBe(true);
    expect(policy.showLoginCard).toBe(false);
  });

  it("maps capabilities onto composer / setup surfaces", () => {
    const policy = resolveExternalUiPolicy(
      row({
        capabilities: {
          mcp: true,
          image_prompts: true,
          skills: false,
          builtin_tools: false,
          shell_approval: true,
          schedules: false,
          host_llm: false,
          host_prompts: false,
          usage: true,
        },
      }),
    );
    expect(policy.surfaces).toEqual({
      skills: false,
      mcp: true,
      builtinTools: false,
      shellApproval: true,
      attachments: true,
      usage: true,
      schedules: false,
      hostLlm: false,
      promptsSkills: false,
    });
  });

  it("defaults missing capability keys to false", () => {
    const caps = normalizeExternalCapabilities({ turn_stream: true });
    expect(caps.turn_stream).toBe(true);
    expect(caps.mcp).toBe(false);
    expect(caps.host_llm).toBe(false);
    expect(surfacesFromCapabilities(caps).mcp).toBe(false);
  });

  it("login card follows /profiles show_login_card (detect-gated server-side)", () => {
    const hidden = resolveExternalUiPolicy(
      row({
        ui: {
          profile: "external_vendor_auth",
          show_model_picker: false,
          show_reasoning_picker: false,
          show_login_card: false,
        },
      }),
    );
    expect(hidden.showLoginCard).toBe(false);
    expect(hidden.uiProfile).toBe("external_vendor_auth");
    const shown = resolveExternalUiPolicy(
      row({
        ui: {
          profile: "external_vendor_auth",
          show_model_picker: false,
          show_reasoning_picker: false,
          show_login_card: true,
        },
      }),
    );
    expect(shown.showLoginCard).toBe(true);
  });

  it("install card follows /profiles show_install_card + install report", () => {
    const shown = resolveExternalUiPolicy(
      row({
        ui: {
          profile: "external_vendor_auth",
          show_model_picker: false,
          show_reasoning_picker: false,
          show_login_card: false,
          show_install_card: true,
        },
        install: {
          state: "missing",
          path_on_user_path: false,
          can_repair_path: false,
          can_install: true,
          install_root: "D:\\acowork-vendor-cli",
        },
      }),
    );
    expect(shown.showInstallCard).toBe(true);
    expect(shown.showLoginCard).toBe(false);
    expect(shown.install?.can_install).toBe(true);
    const hidden = resolveExternalUiPolicy(
      row({
        ui: {
          profile: "external_standard",
          show_model_picker: false,
          show_reasoning_picker: false,
          show_login_card: false,
          show_install_card: false,
        },
      }),
    );
    expect(hidden.showInstallCard).toBe(false);
    expect(hidden.install).toBeNull();
  });

  it("passes login guide from /profiles for local/remote UX", () => {
    const policy = resolveExternalUiPolicy(
      row({
        ui: {
          profile: "external_vendor_auth",
          show_model_picker: false,
          show_reasoning_picker: false,
          show_login_card: true,
        },
        login: {
          mode: "cli",
          can_launch: true,
          command: "claude auth login",
        },
      }),
    );
    expect(policy.showLoginCard).toBe(true);
    expect(policy.login?.command).toBe("claude auth login");
    expect(policy.login?.can_launch).toBe(true);
  });

  it("picks preferred profile by id or engine_kind", () => {
    const rows = [
      row({ id: "a", engine_kind: "external.a" }),
      row({ id: "b", engine_kind: "external.b" }),
    ];
    expect(pickExternalProfile(rows, "b")?.id).toBe("b");
    expect(pickExternalProfile(rows, "external.a")?.id).toBe("a");
    expect(pickExternalProfile(rows)?.id).toBe("a");
  });

  it("builds policy from AgentMeta track=external", () => {
    const policy = policyFromAgentMeta({
      track: "external",
      engine_kind: "external.hermes",
      ui_profile: "external_vendor_auth",
      capabilities_json: JSON.stringify({
        model_list: true,
        reasoning: false,
        mcp: true,
        shell_approval: true,
      }),
    });
    expect(policy?.showModelPicker).toBe(true);
    expect(policy?.showReasoningPicker).toBe(false);
    expect(policy?.surfaces.mcp).toBe(true);
    expect(policy?.surfaces.shellApproval).toBe(true);
    expect(policy?.surfaces.hostLlm).toBe(false);
    // Meta has no live detect — card stays off until `/profiles` lands.
    expect(policy?.showLoginCard).toBe(false);
    expect(policyFromAgentMeta({ track: "builtin" })).toBeNull();
  });

  it("detects external via track; legacy agent_id fallback only", () => {
    expect(isExternalAgent({ track: "external" })).toBe(true);
    expect(isExternalAgent({ agent_id: "com.acowork.sample.harness" })).toBe(false);
    expect(isExternalAgent({ agent_id: "com.acowork.operator" })).toBe(false);
    // Pre-binding sample id still recognised when meta was wiped.
    expect(isExternalAgent({ agent_id: "com.acowork.external.dsh" })).toBe(true);
    expect(policyFromAgentMeta({ agent_id: "com.acowork.external.dsh" })).not.toBeNull();
    expect(
      policyFromAgentMeta({
        track: "external",
        agent_id: "com.acowork.sample.harness",
      }),
    ).not.toBeNull();
  });
});

describe("launchVendorCliLogin error reporting", () => {
  const stubFetch = (body: string, status: number) => {
    const original = globalThis.fetch;
    globalThis.fetch = (async () =>
      new Response(body, { status })) as unknown as typeof globalThis.fetch;
    return () => {
      globalThis.fetch = original;
    };
  };

  it("keeps a JSON error field", async () => {
    const restore = stubFetch(JSON.stringify({ error: "no bound Engine Profile" }), 400);
    await expect(launchVendorCliLogin("a1", "http://gw")).rejects.toThrow(
      "no bound Engine Profile",
    );
    restore();
  });

  // A plain-text rejection (axum extractor 400) used to surface as a bare
  // "HTTP 400" — the message the user saw on the codex login button.
  it("falls back to the plain-text body, not the status", async () => {
    const restore = stubFetch("Failed to deserialize the JSON body", 400);
    await expect(launchVendorCliLogin("a1", "http://gw")).rejects.toThrow(
      "Failed to deserialize the JSON body",
    );
    restore();
  });
});
