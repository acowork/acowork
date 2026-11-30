// @vitest-environment jsdom
/**
 * SkillOriginBadge — the "包内 / 自装" mark on a SkillBrowser row (ADR-124 D10).
 *
 * The badge is a pure rendering of the backend's `origin` field. What must not
 * regress:
 *   1. the two layers read differently — a self-installed skill that shows
 *      "包内" is a lie about an upgrade (the package layer is replaced, the
 *      instance layer survives);
 *   2. an absent field renders nothing. Runtimes that predate the two-layer
 *      merge send no `origin`; guessing one from a path or an author would be
 *      business logic in the presentation layer, and wrong half the time.
 *
 * The i18n mock returns the key path, so the assertions are about which key
 * the badge resolves — the words themselves live in the locale files, where
 * `check-i18n` guards them.
 */
import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { SkillOriginBadge } from "./SkillOriginBadge";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

describe("SkillOriginBadge", () => {
  it("marks a skill shipped in the .bot as bundled", () => {
    render(<SkillOriginBadge origin="package" />);
    const badge = screen.getByText("skillsPanel.originPackage");
    expect(badge).toBeDefined();
    expect(badge.getAttribute("data-skill-origin")).toBe("package");
  });

  it("marks an agent-installed skill as self-installed", () => {
    render(<SkillOriginBadge origin="instance" />);
    const badge = screen.getByText("skillsPanel.originInstance");
    expect(badge).toBeDefined();
    expect(badge.getAttribute("data-skill-origin")).toBe("instance");
  });

  it("renders nothing when the Runtime sends no origin", () => {
    const { container } = render(<SkillOriginBadge />);
    expect(container.innerHTML).toBe("");
  });

  it("renders nothing for a value the contract does not define", () => {
    // `SkillOrigin` is `package | instance`; a malformed payload must not paint
    // a badge that means something (that is what `?? "package"` would do).
    const { container } = render(
      <SkillOriginBadge origin={"legacy" as unknown as "package"} />,
    );
    expect(container.innerHTML).toBe("");
  });
});