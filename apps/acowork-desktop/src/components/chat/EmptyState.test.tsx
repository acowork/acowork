/**
 * EmptyState — the first screen of a new session. It advertises the two
 * command-palette shortcuts, so the check is simply that both hints are on
 * screen with the key they actually listen for (`paletteModeForShortcut`:
 * Alt+F search / Alt+N create).
 */
import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { EmptyState } from "./EmptyState";

describe("EmptyState", () => {
  it("lists the Alt+F / Alt+N shortcut hints under the tagline", () => {
    render(<EmptyState />);
    const rows = screen.getAllByRole("listitem").map((li) => li.textContent);
    expect(rows).toEqual([
      "Alt+FchatView.shortcutSearchHint",
      "Alt+NchatView.shortcutCreateHint",
    ]);
  });
});
