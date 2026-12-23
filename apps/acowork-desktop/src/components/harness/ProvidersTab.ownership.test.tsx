//! Regression guard for the 公共 / 我的 / 其他用户 card split on the Providers
//! tab, from an administrator's point of view.
//!
//! An administrator writes every row and key (`caller.can_write`), but the
//! Edit button used to be gated on "do I hold a credential here" — and a key
//! an administrator adds to a 公共 row is stored shared (no owner), so Edit
//! never appeared on any 公共 row while Remove always did. Another account's
//! private rows also landed in the 公共 card because the split was "not mine"
//! rather than "ownerless".

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import i18n from "../../i18n";
import { useAuthStore } from "../../stores/authStore";
import { ProvidersTab } from "./HarnessTabs";

const keys = [
  // 公共 row, key added by an administrator → stored shared, ownerless.
  { provider: "openrouter", account_id: "acc-public", alias: "k", key_preview: "sk-…1" },
  // Another account's private row.
  { provider: "minimax", account_id: "acc-private", alias: "k", key_preview: "sk-…2", owner_user_id: "u-other" },
];

const providers = [
  { id: "openrouter", name: "OpenRouter", model_count: 0, owner_user_id: undefined },
  { id: "minimax", name: "MiniMax", model_count: 0, owner_user_id: "u-other" },
];

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => keys) }));

function stubFetch() {
  vi.stubGlobal(
    "fetch",
    vi.fn((url: string) => {
      const body = url.includes("/api/models") ? { providers } : {};
      return Promise.resolve({ ok: true, status: 200, json: () => Promise.resolve(body) });
    }),
  );
}

describe("ProvidersTab ownership split (admin)", () => {
  beforeEach(() => {
    stubFetch();
    useAuthStore.setState({
      account: { user_id: "u-admin", username: "admin", display_name: "Admin", role: "admin" } as never,
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("shows Edit on an ownerless 公共 row the admin holds no personal key on", async () => {
    render(<ProvidersTab />);

    await waitFor(() =>
      expect(screen.getByText(i18n.t("harness.publicProviders", { count: 1 }))).toBeTruthy(),
    );
    expect(screen.getAllByRole("button", { name: i18n.t("harness.edit") })).toHaveLength(2);
  });

  it("keeps another account's private row out of the 公共 card", async () => {
    render(<ProvidersTab />);

    await waitFor(() =>
      expect(screen.getByText(i18n.t("harness.othersProviders", { count: 1 }))).toBeTruthy(),
    );
    expect(screen.getByText(i18n.t("harness.publicProviders", { count: 1 }))).toBeTruthy();
    expect(screen.queryByText(i18n.t("harness.myProviders", { count: 1 }))).toBeNull();
  });
});
