/**
 * The macOS screen-recording guidance dialog's one branch that can go wrong:
 * what "I turned it on" does with the live answer.
 *
 * `screenshot_permission_granted` is the only source of truth (the switch in
 * System Settings is invisible to us), so a stale "granted" would tell a user
 * who is still blocked to go relaunch the app, and a stale "denied" would keep
 * nagging someone who already fixed it. Both directions are pinned here.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
// Key paths, not translations: the assertions here are about which branch of
// the dialog is on screen, and copies change far more often than branches.
vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

type Handler = () => void;
const handlers: Record<string, Handler> = {};
vi.mock("@tauri-apps/api/event", () => ({
  listen: (name: string, cb: Handler) => {
    handlers[name] = cb;
    return Promise.resolve(() => {});
  },
}));

import { ScreenPermissionDialog } from "./ScreenPermissionDialog";

const EVENT = "desktop://screenshot-permission";

async function openDialog() {
  await act(async () => {
    handlers[EVENT]?.();
  });
  await screen.findByRole("alertdialog");
}

beforeEach(() => {
  vi.mocked(invoke).mockReset();
});

afterEach(cleanup);

describe("ScreenPermissionDialog", () => {
  it("stops at the relaunch step once the permission is actually on", async () => {
    vi.mocked(invoke).mockResolvedValue(true);
    render(<ScreenPermissionDialog />);
    await openDialog();

    fireEvent.click(screen.getByText("screenshot.permission.recheck"));

    await waitFor(() =>
      expect(screen.getByText("screenshot.permission.grantedBody")).toBeTruthy(),
    );
    // The guidance steps are gone — the only thing left is the relaunch notice.
    expect(screen.queryByText("screenshot.permission.steps")).toBeNull();
  });

  it("keeps the steps and says so when the switch is still off", async () => {
    vi.mocked(invoke).mockResolvedValue(false);
    render(<ScreenPermissionDialog />);
    await openDialog();

    fireEvent.click(screen.getByText("screenshot.permission.recheck"));

    await waitFor(() =>
      expect(screen.getByText("screenshot.permission.stillBlocked")).toBeTruthy(),
    );
    expect(screen.getByText("screenshot.permission.steps")).toBeTruthy();
  });

  it("asks the OS to open the Screen Recording pane", async () => {
    vi.mocked(invoke).mockResolvedValue(undefined);
    render(<ScreenPermissionDialog />);
    await openDialog();

    fireEvent.click(screen.getByText("screenshot.permission.openSettings"));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("screenshot_open_permission_settings"),
    );
  });
});
