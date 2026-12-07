/**
 * The phone-pairing dialog must reuse the settings card, not re-implement
 * it: same help copy, same expiry line, same address line, and a code
 * minted on open (the user opened the dialog to scan, not to read a button).
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("../../lib/pairing", () => ({
  createPairingQr: vi.fn(async () => ({
    dataUrl: "data:image/png;base64,QQ==",
    baseUrl: "http://192.168.1.9:19876",
    expiresAt: Date.now() + 60_000,
  })),
  NoLanAddressError: class NoLanAddressError extends Error {},
}));

import { ConnectPhoneDialog } from "./ConnectPhoneDialog";
import { createPairingQr } from "../../lib/pairing";

beforeEach(() => {
  vi.mocked(createPairingQr).mockClear();
});
afterEach(cleanup);

describe("ConnectPhoneDialog", () => {
  it("shows the settings card and mints a code on open", async () => {
    render(<ConnectPhoneDialog open onClose={() => {}} />);

    // The card's own copy — same keys the settings page renders.
    expect(screen.getByText("settings.pairingHelp")).toBeTruthy();
    expect(screen.getByText("settings.pairingTitle")).toBeTruthy();

    await waitFor(() => expect(createPairingQr).toHaveBeenCalledTimes(1));
    expect(screen.getByText("settings.pairingAddress")).toBeTruthy();
  });

  it("renders nothing while closed", () => {
    render(<ConnectPhoneDialog open={false} onClose={() => {}} />);
    expect(screen.queryByText("settings.pairingHelp")).toBeNull();
  });
});
