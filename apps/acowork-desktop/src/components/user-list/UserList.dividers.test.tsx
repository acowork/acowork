/**
 * The sidebar's row hairlines were removed (agent rows, project-group rows
 * and user rows alike) — the three groups now read as one column without
 * rules between them. This pins that contract: NO user row carries the
 * divider, in a multi-row group or a single-row one.
 *
 * The other sidebars (pm, extensions) keep their own hairline; this file
 * only governs the chat sidebar.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { execSync } from "node:child_process";
import { readFileSync, existsSync } from "node:fs";
import { resolve } from "node:path";
import { render, screen, act, fireEvent } from "@testing-library/react";
import { UserList } from "./UserList";
import { SIDEBAR_GROUP_BANNER_CN } from "../common/sidebarGroupBanner";
import { useAuthStore } from "../../stores/authStore";
import { useProjectGroupStore } from "../../stores/projectGroupStore";
import type { Role, UserAccount } from "../../lib/types";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async () => ({})),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
}));

function account(role: Role, user_id: string, display_name: string): UserAccount {
  return {
    user_id,
    username: user_id,
    display_name,
    role,
    language: "en",
    timezone: "UTC",
    created_at: "2025-01-01T00:00:00Z",
    updated_at: "2025-01-01T00:00:00Z",
  };
}

const DIVIDER = "row-divider-b";

/**
 * A `::after` box only exists at all if `content` is set — without it the
 * pseudo-element is not generated and the hairline silently does not
 * render, no matter how correct `border-b` / `bottom-0` / the colour are.
 * Tailwind v4.3 ships NO `after:content-*` utility (verified against the
 * built bundle), so hand-rolled `after:border-b` rows cannot be fixed in
 * JSX at all: the divider is the shared `.row-divider-b` class in
 * globals.css. This guard keeps anyone from reintroducing the dead form.
 *
 * Repo-wide rather than per-component because the bug hit five sidebars
 * at once, and a className assertion cannot catch it (the class is
 * present either way) — only the stylesheet tells.
 */
it("no row draws a divider through a bare after:border-b utility", () => {
  const root = resolve(__dirname, "..", "..", "..");
  const files = execSync(`git ls-files --cached --others --exclude-standard "src/**/*.tsx"`, { encoding: "utf8", cwd: root })
    .split(String.fromCharCode(10))
    .filter(Boolean)
    // `git ls-files` without --cached also lists index entries whose file
    // is gone from the working tree; a deleted-but-unstaged component
    // would then blow up the scan with ENOENT instead of a clean verdict.
    .filter((f) => existsSync(resolve(root, f)))
    // This file legitimately mentions `after:border-b` in assertions.
    .filter((f) => !/\.test\.tsx?$/.test(f));
  const offenders: string[] = [];
  for (const f of files) {
    for (const line of readFileSync(resolve(root, f), "utf8").split(String.fromCharCode(10))) {
      if (/after:border-[bt]/.test(line)) offenders.push(`${f}: ${line.trim()}`);
    }
  }
  expect(offenders).toEqual([]);
});

describe("UserList rows carry the agent-list hairline", () => {
  beforeEach(() => {
    const self = account("admin", "u-self", "Alice");
    const peerA = account("user", "u-peer-a", "Bravo");
    const peerB = account("user", "u-peer-b", "Chandra");
    useAuthStore.setState({
      accountState: "ready",
      status: "logged_in",
      account: self,
      accessToken: "token",
      viewAsUserId: null,
      registrationOpen: false,
    });
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: true,
        status: 200,
        json: async () => ({ accounts: [self, peerA, peerB] }),
        text: async () => "{}",
      })),
    );
    useProjectGroupStore.setState({ groups: [], dms: [], activeGroupId: null });
  });

  it("draws no hairline between user rows", async () => {
    await act(async () => {
      render(<UserList />);
    });
    // The user band is collapsed by default (clean-style sidebar groups all
    // start folded), so open it before looking for rows.
    await act(async () => {
      fireEvent.click(screen.getByTestId("user-group-header"));
    });

    // The sidebar's row separators were removed: the agent rows, the
    // project-group rows and the user rows all read as one column now, so
    // no row in any of the three groups carries a rule.
    for (const id of ["u-self", "u-peer-a", "u-peer-b"]) {
      expect(screen.getByTestId(`user-row-${id}`).className).not.toContain(DIVIDER);
    }
  });

  it("draws no hairline on a single-row group either", async () => {
    useAuthStore.setState({ account: account("admin", "u-self", "Alice") });
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: true,
        status: 200,
        json: async () => ({ accounts: [useAuthStore.getState().account!] }),
        text: async () => "{}",
      })),
    );

    await act(async () => {
      render(<UserList />);
    });
    // The user band is collapsed by default (clean-style sidebar groups all
    // start folded), so open it before looking for rows.
    await act(async () => {
      fireEvent.click(screen.getByTestId("user-group-header"));
    });

    expect(screen.getByTestId("user-row-u-self").className).not.toContain(DIVIDER);
  });

  it("leads the group header with a users glyph, matching the node band", async () => {
    // The node band in AgentList leads with a 12px Monitor icon (a machine,
    // not an agent); this band is the sibling case and must carry the same
    // weight of glyph or the two bands read as different kinds of label.
    // Asserted on the rendered header, not the source: this suite already
    // renders UserList for the divider/band checks.
    await act(async () => {
      render(<UserList />);
    });
    // The user band is collapsed by default (clean-style sidebar groups all
    // start folded), so open it before looking for rows.
    await act(async () => {
      fireEvent.click(screen.getByTestId("user-group-header"));
    });

    const header = screen.getByTestId("user-group-header");
    const glyph = header.querySelector("svg.lucide-users");
    expect(glyph).not.toBeNull();
    // ...and the collapse chevron after it — the same order as the node band
    // (Monitor → chevron), so the two bands read as siblings. Ordering is
    // read off the DOM index rather than compareDocumentPosition: the glyph
    // and the chevron are siblings inside a flex row, but the button also
    // holds text nodes, so the bitmask carries DOCUMENT_POSITION_CONTAINED
    // and would not compare equal to a single flag.
    const chevron = header.querySelector("svg.lucide-chevron-right");
    expect(chevron).not.toBeNull();
    const order = [...header.querySelectorAll("svg")].map((el) =>
      el.classList.contains("lucide-users") ? "users" : "chevron",
    );
    // clean-style: the glyph leads and the chevron trails (the glyph names the
    // band, the chevron is the toggle), matching the L1 tree rows.
    expect(order).toEqual(["users", "chevron"]);
    // Decorative: the band's own aria-label already names it, so a hidden
    // glyph must not be announced twice.
    expect(glyph!.getAttribute("aria-hidden")).toBe("true");
  });

  it("leaves the group band transparent, like the node band", async () => {
    // clean-style flattened L2 headers: both the Users band and the Agents
    // node band are transparent rows over the sidebar surface, so the tree
    // reads as one column instead of stacked capsules. A `panel-block` fill
    // (or a `dark:bg-*` pair) here would bring that stacking back.
    await act(async () => {
      render(<UserList />);
    });
    // The user band is collapsed by default (clean-style sidebar groups all
    // start folded), so open it before looking for rows.
    await act(async () => {
      fireEvent.click(screen.getByTestId("user-group-header"));
    });

    const band = screen.getByTestId("user-group-header").parentElement!;
    expect(band.className).not.toContain("bg-panel-block");
    expect(band.className).toContain(SIDEBAR_GROUP_BANNER_CN);
    expect(band.className).not.toMatch(/dark:bg-/);
    expect(band.className).toContain("flex w-full items-center");
  });
});
