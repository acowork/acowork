import { describe, expect, it } from "vitest";
import {
  isRegisteredUiProfile,
  pickExternalProfile,
  policyFromAgentMeta,
  resolveExternalUiPolicy,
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

  it("vendor_auth profile defaults showLoginCard when ui flag is off", () => {
    const policy = resolveExternalUiPolicy(
      row({
        ui: {
          profile: "external_vendor_auth",
          show_model_picker: false,
          show_reasoning_picker: false,
          show_login_card: false,
        },
      }),
    );
    expect(policy.showLoginCard).toBe(true);
    expect(policy.uiProfile).toBe("external_vendor_auth");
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
      capabilities_json: JSON.stringify({ model_list: true, reasoning: false }),
    });
    expect(policy?.showModelPicker).toBe(true);
    expect(policy?.showReasoningPicker).toBe(false);
    expect(policy?.showLoginCard).toBe(true);
    expect(policyFromAgentMeta({ track: "builtin" })).toBeNull();
  });
});
