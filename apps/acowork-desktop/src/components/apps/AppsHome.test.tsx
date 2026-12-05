/**
 * Apps home — Recommended / Installed / Gallery (2-row page + search + local).
 */
import { describe, expect, it, vi } from "vitest";
import type { ComponentProps } from "react";
import { fireEvent, render, screen, within } from "@testing-library/react";
import type { AppDto, InstallJobDto } from "../../lib/apps-api";
import { mergeGalleryCards, type GalleryApp } from "../../lib/appGallery";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({
    t: (key: string, vars?: Record<string, string | number>) => {
      if (!vars) return key;
      return `${key}:${JSON.stringify(vars)}`;
    },
  }),
}));

import {
  AppsHome,
  GALLERY_PAGE_SIZE,
  galleryPageSlice,
  type AppsHomeActions,
} from "./AppsHome";

function app(partial: Partial<AppDto> & Pick<AppDto, "id" | "name">): AppDto {
  return {
    version: "1.0.0",
    description: "",
    icon: "",
    builtin: false,
    enabled: true,
    status: "ready",
    port: 1,
    runtime: "generic",
    mcp_path: "/mcp",
    mcp_gateway_path: "/api/apps/x/mcp",
    mcp_url: null,
    ui_path: "/ui/",
    ui_mode: "webview",
    nav_label: "",
    nav_icon: "",
    nav_order: 0,
    health_path: "/health",
    permissions: [],
    ...partial,
  };
}

function gallery(partial: Partial<GalleryApp> & Pick<GalleryApp, "id" | "name">): GalleryApp {
  return {
    summary: "summary",
    publisher: { id: "acowork", display_name: "ACowork" },
    license: "MIT",
    repository: "https://github.com/acowork/x",
    categories: [],
    package: { url: "https://gallery/x.app.zip", sha256: "0".repeat(64) },
    readme_md: "",
    source_path: "apps/acowork/x",
    ...partial,
  };
}

const RECOMMENDED_ONE = gallery({ id: "wordcraft", name: "WordCraft" });
const RECOMMENDED_TWO = gallery({ id: "gridcraft", name: "GridCraft" });

const NO_ACTIONS: AppsHomeActions = {
  onSelect: vi.fn(),
  onOpen: vi.fn(),
  onInstallMissing: vi.fn(),
  onInstallLocal: vi.fn(),
};

function makeProps(overrides: Partial<ComponentProps<typeof AppsHome>> = {}) {
  const recommended = mergeGalleryCards([RECOMMENDED_ONE, RECOMMENDED_TWO], []);
  return {
    recommended,
    installed: [],
    catalog: recommended,
    jobsByCard: new Map<string, InstallJobDto>(),
    missingCount: 2,
    allRecommendedInstalled: false,
    catalogIncomplete: false,
    busy: false,
    batchActive: false,
    error: null,
    actions: NO_ACTIONS,
    ...overrides,
  };
}

const recommendedShelf = () => screen.getByRole("region", { name: "extensions.recommendedTitle" });
const installedShelf = () => screen.getByRole("region", { name: "extensions.installedTitle" });
const galleryShelf = () => screen.getByRole("region", { name: "extensions.galleryTitle" });

describe("galleryPageSlice", () => {
  it(`pages by ${GALLERY_PAGE_SIZE} (2 rows × 5 cols)`, () => {
    const cards = Array.from({ length: 12 }, (_, i) =>
      mergeGalleryCards([gallery({ id: `a${i}`, name: `App ${i}` })], [])[0]!,
    );
    const first = galleryPageSlice(cards, 0);
    expect(first.pageCards).toHaveLength(GALLERY_PAGE_SIZE);
    expect(first.pageCount).toBe(2);
    const second = galleryPageSlice(cards, 1);
    expect(second.pageCards).toHaveLength(2);
    expect(second.pageIndex).toBe(1);
  });
});

describe("AppsHome shelves", () => {
  it("renders recommended, installed, and gallery regions", () => {
    render(<AppsHome {...makeProps()} />);
    expect(recommendedShelf()).toBeTruthy();
    expect(installedShelf()).toBeTruthy();
    expect(galleryShelf()).toBeTruthy();
    expect(within(recommendedShelf()).getByText("WordCraft")).toBeTruthy();
    expect(within(installedShelf()).queryByText("WordCraft")).toBeNull();
  });

  it("lists every installed app in the installed shelf", () => {
    const cards = mergeGalleryCards(
      [RECOMMENDED_ONE, gallery({ id: "figcraft", name: "FigCraft" })],
      [
        app({ id: "wordcraft", name: "WordCraft" }),
        app({ id: "figcraft", name: "FigCraft", status: "starting" }),
      ],
    );
    render(
      <AppsHome
        {...makeProps({
          recommended: cards.slice(0, 1),
          installed: cards.filter((c) => c.installed),
          catalog: cards,
        })}
      />,
    );

    const shelf = within(installedShelf());
    expect(shelf.getByText("WordCraft")).toBeTruthy();
    expect(shelf.getByText("FigCraft")).toBeTruthy();
  });

  it("lays shelves out on the same compact grid", () => {
    const cards = mergeGalleryCards([RECOMMENDED_ONE], [app({ id: "wordcraft", name: "WordCraft" })]);
    render(<AppsHome {...makeProps({ recommended: cards, installed: cards, catalog: cards })} />);

    const grid = (region: HTMLElement) =>
      region.querySelector<HTMLElement>('[class*="grid-cols-2"]');
    expect(grid(recommendedShelf())!.className).toBe(grid(installedShelf())!.className);
    expect(grid(recommendedShelf())!.innerHTML).not.toContain("aspect-square");
  });

  it("hugs its content instead of stretching into an empty pane", () => {
    const cards = mergeGalleryCards([RECOMMENDED_ONE], [app({ id: "wordcraft", name: "WordCraft" })]);
    const { container } = render(
      <AppsHome {...makeProps({ recommended: cards, installed: cards, catalog: cards })} />,
    );

    expect(installedShelf().className).not.toContain("flex-1");
    expect(recommendedShelf().className).not.toContain("max-h-");
    expect(container.querySelectorAll(".overlay-scrollbar")).toHaveLength(1);
  });

  it("says so instead of drawing an empty box on a cold machine", () => {
    render(<AppsHome {...makeProps()} />);
    expect(within(installedShelf()).getByText("extensions.installedEmpty")).toBeTruthy();
  });

  it("puts install-local on the gallery header and opens the local picker", () => {
    const onInstallLocal = vi.fn();
    render(
      <AppsHome {...makeProps({ actions: { ...NO_ACTIONS, onInstallLocal } })} />,
    );
    fireEvent.click(
      within(galleryShelf()).getByRole("button", { name: /extensions.installLocal/ }),
    );
    expect(onInstallLocal).toHaveBeenCalledTimes(1);
  });

  it("filters the gallery shelf by search and pages when needed", () => {
    const many = Array.from({ length: 12 }, (_, i) =>
      gallery({ id: `craft-${i}`, name: i === 0 ? "UniqueZed" : `Craft${i}` }),
    );
    const catalog = mergeGalleryCards(many, []);
    render(<AppsHome {...makeProps({ catalog })} />);

    const shelf = within(galleryShelf());
    expect(shelf.getByTestId("gallery-page-grid").children.length).toBe(GALLERY_PAGE_SIZE);
    fireEvent.click(shelf.getByLabelText("extensions.galleryNext"));
    expect(shelf.getByTestId("gallery-page-label").textContent).toContain('"page":2');

    fireEvent.change(shelf.getByLabelText("extensions.search"), {
      target: { value: "UniqueZed" },
    });
    expect(shelf.getByText("UniqueZed")).toBeTruthy();
    // Pager strip stays mounted; next is disabled on a single page.
    expect(shelf.getByTestId("gallery-pager")).toBeTruthy();
    expect((shelf.getByLabelText("extensions.galleryNext") as HTMLButtonElement).disabled).toBe(
      true,
    );
  });
});

describe("AppsHome verbs", () => {
  const installedWordcraft = () =>
    mergeGalleryCards([RECOMMENDED_ONE], [app({ id: "wordcraft", name: "WordCraft" })]);

  it("selects a card from the installed shelf", () => {
    const onSelect = vi.fn();
    const cards = installedWordcraft();
    render(
      <AppsHome
        {...makeProps({
          recommended: cards,
          installed: cards,
          catalog: cards,
          missingCount: 0,
          actions: { ...NO_ACTIONS, onSelect },
        })}
      />,
    );
    fireEvent.click(within(installedShelf()).getByRole("button", { name: /WordCraft/ }));
    expect(onSelect).toHaveBeenCalledWith("wordcraft");
  });

  it("opens an installed app from the installed shelf", () => {
    const onOpen = vi.fn();
    const cards = installedWordcraft();
    render(
      <AppsHome
        {...makeProps({
          recommended: cards,
          installed: cards,
          catalog: cards,
          missingCount: 0,
          actions: { ...NO_ACTIONS, onOpen },
        })}
      />,
    );
    fireEvent.click(
      within(installedShelf()).getByRole("button", { name: "extensions.open" }),
    );
    expect(onOpen).toHaveBeenCalledWith(expect.objectContaining({ id: "wordcraft" }));
  });

  it("refuses to open an app the Gateway is not ready on", () => {
    const cards = mergeGalleryCards(
      [RECOMMENDED_ONE],
      [app({ id: "wordcraft", name: "WordCraft", status: "starting" })],
    );
    render(
      <AppsHome {...makeProps({ recommended: cards, installed: cards, catalog: cards, missingCount: 0 })} />,
    );
    const open = within(installedShelf()).getByRole("button", { name: "extensions.open" });
    expect((open as HTMLButtonElement).disabled).toBe(true);
  });

  it("starts the batch only from the recommended shelf's footer", () => {
    const onInstallMissing = vi.fn();
    render(<AppsHome {...makeProps({ actions: { ...NO_ACTIONS, onInstallMissing } })} />);
    fireEvent.click(
      within(recommendedShelf()).getByRole("button", {
        name: /extensions.recommendedInstallAll/,
      }),
    );
    expect(onInstallMissing).toHaveBeenCalledTimes(1);
  });

  it("turns the batch button into copy once everything is installed", () => {
    render(<AppsHome {...makeProps({ missingCount: 0, allRecommendedInstalled: true })} />);
    expect(screen.getByText("extensions.recommendedAllInstalled")).toBeTruthy();
    expect(
      screen.queryByRole("button", { name: "extensions.recommendedInstallAll" }),
    ).toBeNull();
  });

  it("shows a running job on the tile it belongs to instead of a badge", () => {
    const job: InstallJobDto = {
      job_id: "job-1",
      hint_id: "wordcraft",
      phase: "download",
      received_bytes: 5_000_000,
      total_bytes: 20_000_000,
      started_at: 1_700_000_000,
    };
    render(<AppsHome {...makeProps({ jobsByCard: new Map([["wordcraft", job]]) })} />);
    expect(within(recommendedShelf()).getByText("extensions.downloading")).toBeTruthy();
    expect(within(recommendedShelf()).getByText("25%")).toBeTruthy();
  });
});
