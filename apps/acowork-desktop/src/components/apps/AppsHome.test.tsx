/**
 * Apps home — the two capsule shelves (推荐 above, 已安装 below).
 *
 * The pane's job is answering "what can I get" AND "what do I already have";
 * it used to answer only the first, leaving every installed app reachable
 * only through the full-catalog list on the left. These pins hold the split:
 * two named regions, the curated four in the top one, every local install in
 * the bottom one, and the three verbs (select / open / batch install) routed
 * to the callbacks the view owns.
 */
import { describe, expect, it, vi } from "vitest";
import type { ComponentProps } from "react";
import { fireEvent, render, screen, within } from "@testing-library/react";
import type { AppDto, InstallJobDto } from "../../lib/apps-api";
import { mergeGalleryCards, type GalleryApp } from "../../lib/appGallery";

// The key-echo convention: t() returns the key, so assertions pin keys.
vi.mock("../../i18n/useTranslation", () => ({
    useTranslation: () => ({ t: (key: string) => key }),
}));

import { AppsHome, type AppsHomeActions } from "./AppsHome";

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
};

function makeProps(overrides: Partial<ComponentProps<typeof AppsHome>> = {}) {
    return {
        recommended: mergeGalleryCards([RECOMMENDED_ONE, RECOMMENDED_TWO], []),
        installed: [],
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

describe("AppsHome shelves", () => {
    it("renders the two capsules as separate named regions", () => {
        render(<AppsHome {...makeProps()} />);
        expect(recommendedShelf()).toBeTruthy();
        expect(installedShelf()).toBeTruthy();
        // The recommended shelf owns the curated tiles, not the installed one.
        expect(within(recommendedShelf()).getByText("WordCraft")).toBeTruthy();
        expect(within(installedShelf()).queryByText("WordCraft")).toBeNull();
    });

    it("lists every installed app in the lower shelf with its status and version", () => {
        const cards = mergeGalleryCards(
            [RECOMMENDED_ONE, gallery({ id: "figcraft", name: "FigCraft" })],
            [app({ id: "wordcraft", name: "WordCraft" }), app({ id: "figcraft", name: "FigCraft", status: "starting" })],
        );
        render(<AppsHome {...makeProps({ recommended: cards.slice(0, 1), installed: cards.filter((c) => c.installed) })} />);

        const shelf = within(installedShelf());
        expect(shelf.getByText("WordCraft")).toBeTruthy();
        expect(shelf.getByText("FigCraft")).toBeTruthy();
        // Status is words, not colour alone — and one of them really is starting.
        expect(shelf.getByText("extensions.statusReady")).toBeTruthy();
        expect(shelf.getByText("extensions.statusStarting")).toBeTruthy();
    });

    it("lays both shelves out on the same two-column grid", () => {
        // A single-column installed list wasted half the pane: the two
        // shelves must read as one layout, two columns from `xl` up and one
        // below it. Pinned by comparing the grids rather than the class
        // string, so the two cannot drift apart one at a time.
        const cards = mergeGalleryCards([RECOMMENDED_ONE], [app({ id: "wordcraft", name: "WordCraft" })]);
        render(<AppsHome {...makeProps({ recommended: cards, installed: cards })} />);

        const grid = (region: HTMLElement) =>
            region.querySelector<HTMLElement>('[class*="xl:grid-cols-2"]');
        const recommendedGrid = grid(recommendedShelf());
        const installedGrid = grid(installedShelf());
        expect(recommendedGrid).not.toBeNull();
        expect(installedGrid).not.toBeNull();
        expect(installedGrid!.className).toBe(recommendedGrid!.className);
        // …and both stack to a single column when the pane is narrow.
        expect(installedGrid!.className).toContain("grid-cols-1");
    });

    it("hugs its content instead of stretching into an empty pane", () => {
        // A capsule that keeps its border and fill all the way down an empty
        // area reads as "there is more here, keep scrolling" when the last app
        // is already on screen. Neither shelf stretches or caps its own
        // height, and the home owns exactly one scroll surface so the two do
        // not fight each other.
        const cards = mergeGalleryCards([RECOMMENDED_ONE], [app({ id: "wordcraft", name: "WordCraft" })]);
        const { container } = render(
            <AppsHome {...makeProps({ recommended: cards, installed: cards })} />,
        );

        expect(installedShelf().className).not.toContain("flex-1");
        expect(recommendedShelf().className).not.toContain("max-h-");
        expect(container.querySelectorAll(".overlay-scrollbar")).toHaveLength(1);
    });

    it("says so instead of drawing an empty box on a cold machine", () => {
        render(<AppsHome {...makeProps()} />);
        expect(within(installedShelf()).getByText("extensions.installedEmpty")).toBeTruthy();
    });
});

describe("AppsHome verbs", () => {
    const installedWordcraft = () =>
        mergeGalleryCards([RECOMMENDED_ONE], [app({ id: "wordcraft", name: "WordCraft" })]);

    it("selects a card from the installed shelf (the detail page lives there)", () => {
        const onSelect = vi.fn();
        const cards = installedWordcraft();
        render(
            <AppsHome
                {...makeProps({
                    recommended: cards,
                    installed: cards,
                    missingCount: 0,
                    actions: { ...NO_ACTIONS, onSelect },
                })}
            />,
        );
        const row = within(installedShelf()).getByRole("button", { name: /WordCraft/ });
        fireEvent.click(row);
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
                    missingCount: 0,
                    actions: { ...NO_ACTIONS, onOpen },
                })}
            />,
        );
        const openButton = within(installedShelf()).getByRole("button", {
            name: "extensions.open",
        });
        fireEvent.click(openButton);
        expect(onOpen).toHaveBeenCalledWith(expect.objectContaining({ id: "wordcraft" }));
    });

    it("refuses to open an app the Gateway is not ready on", () => {
        const cards = mergeGalleryCards(
            [RECOMMENDED_ONE],
            [app({ id: "wordcraft", name: "WordCraft", status: "starting" })],
        );
        render(
            <AppsHome
                {...makeProps({ recommended: cards, installed: cards, missingCount: 0 })}
            />,
        );
        const open = within(installedShelf()).getByRole("button", { name: "extensions.open" });
        expect((open as HTMLButtonElement).disabled).toBe(true);
    });

    it("starts the batch only from the recommended shelf's footer", () => {
        const onInstallMissing = vi.fn();
        render(
            <AppsHome {...makeProps({ actions: { ...NO_ACTIONS, onInstallMissing } })} />,
        );
        fireEvent.click(
            within(recommendedShelf()).getByRole("button", {
                name: "extensions.recommendedInstallAll",
            }),
        );
        expect(onInstallMissing).toHaveBeenCalledTimes(1);
    });

    it("turns the batch button into copy once everything is installed", () => {
        render(
            <AppsHome
                {...makeProps({ missingCount: 0, allRecommendedInstalled: true })}
            />,
        );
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
        render(
            <AppsHome
                {...makeProps({ jobsByCard: new Map([["wordcraft", job]]) })}
            />,
        );
        expect(within(recommendedShelf()).getByText("extensions.downloading")).toBeTruthy();
        expect(within(recommendedShelf()).getByText("25%")).toBeTruthy();
    });
});