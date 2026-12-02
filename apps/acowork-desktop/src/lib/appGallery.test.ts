import { describe, expect, it } from "vitest";
import {
    catalogVersionIsNewer,
    declaredPlatforms,
    filterGalleryCards,
    galleryAttributionLinks,
    galleryPackages,
    installedCards,
    mergeGalleryCards,
    pickPackage,
    type GalleryApp,
} from "./appGallery";
import type { AppDto } from "./apps-api";

function build(id: string) {
    return { url: `https://example.com/figcraft-${id}.app.zip`, sha256: id.repeat(64) };
}

function gallery(partial: Partial<GalleryApp> & Pick<GalleryApp, "id" | "name">): GalleryApp {
    return {
        summary: "summary",
        publisher: { id: "acowork", display_name: "ACowork" },
        license: "MIT",
        repository: "https://github.com/acowork/x",
        categories: [],
        package: null,
        readme_md: "# Hi",
        source_path: "apps/acowork/x",
        ...partial,
    };
}

function installed(partial: Partial<AppDto> & Pick<AppDto, "id" | "name">): AppDto {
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

describe("pickPackage", () => {
    it("takes the build whose platform key matches the host", () => {
        const app = gallery({
            id: "figcraft",
            name: "FigCraft",
            packages: { "windows-x86_64": build("w"), "macos-aarch64": build("m") },
        });
        expect(pickPackage(app, "macos-aarch64")?.url).toBe(build("m").url);
        // The key alone declares the platform, so the Windows entry is never a
        // candidate on a Mac — and nothing here is installable on Linux.
        expect(pickPackage(app, "windows-x86_64")?.url).toBe(build("w").url);
        expect(pickPackage(app, "linux-aarch64")).toBeNull();
    });

    it("lists every published build, primary first, with keys normalized", () => {
        const app = gallery({
            id: "figcraft",
            name: "FigCraft",
            package: { ...build("p"), platforms: ["macos-aarch64"] },
            packages: { "windows-x86_64": build("w") },
        });
        expect(galleryPackages(app).map((b) => b.platforms)).toEqual([
            ["macos-aarch64"],
            ["windows-x86_64"],
        ]);
        expect(declaredPlatforms(app)).toEqual(["macos-aarch64", "windows-x86_64"]);
    });

    it("prefers an exact build over an untagged one", () => {
        const app = gallery({
            id: "figcraft",
            name: "FigCraft",
            package: build("any"),
            packages: { "macos-aarch64": build("m") },
        });
        expect(pickPackage(app, "macos-aarch64")?.url).toBe(build("m").url);
    });

    it("keeps an untagged build installable on any host", () => {
        const app = gallery({ id: "figcraft", name: "FigCraft", package: build("any") });
        expect(pickPackage(app, "linux-x86_64")?.url).toBe(build("any").url);
    });

    it("falls back to the primary build when the host is unknown", () => {
        const app = gallery({
            id: "figcraft",
            name: "FigCraft",
            package: build("p"),
            packages: { "windows-x86_64": build("w") },
        });
        // No verdict is not a verdict: the Gateway's install gate decides, and
        // the entry must not vanish from the catalog.
        expect(pickPackage(app, null)?.url).toBe(build("p").url);
    });

    it("skips entries that are not downloadable", () => {
        const app = gallery({
            id: "figcraft",
            name: "FigCraft",
            packages: { "macos-aarch64": { url: "", sha256: "m".repeat(64) } },
        });
        expect(galleryPackages(app)).toEqual([]);
        expect(pickPackage(app, "macos-aarch64")).toBeNull();
    });
});

describe("mergeGalleryCards", () => {
    it("carries the picked build on the card for every install path", () => {
        const cards = mergeGalleryCards(
            [gallery({ id: "figcraft", name: "FigCraft", packages: { "macos-aarch64": build("m") } })],
            [],
            "macos-aarch64",
        );
        expect(cards[0].badge).toBe("available");
        expect(cards[0].package?.url).toBe(build("m").url);
        expect(cards[0].package?.sha256).toBe("m".repeat(64));
    });

    it("leaves no build on the card when nothing runs here", () => {
        const cards = mergeGalleryCards(
            [gallery({ id: "figcraft", name: "FigCraft", packages: { "windows-x86_64": build("w") } })],
            [],
            "macos-aarch64",
        );
        expect(cards[0].badge).toBe("unsupported");
        expect(cards[0].package).toBeNull();
    });

    it("offers an update only when a build fits, and offers that build", () => {
        const cards = mergeGalleryCards(
            [
                gallery({
                    id: "figcraft",
                    name: "FigCraft",
                    latest_version: "0.18.2",
                    package: { ...build("w"), platforms: ["windows-x86_64"] },
                    packages: { "macos-aarch64": build("m") },
                }),
            ],
            [installed({ id: "figcraft", name: "FigCraft", installed_version: "0.18.1" })],
            "macos-aarch64",
        );
        expect(cards[0].badge).toBe("update");
        expect(cards[0].package?.url).toBe(build("m").url);
    });

    it("marks a catalog entry with no downloadable build catalog_only", () => {
        const cards = mergeGalleryCards([gallery({ id: "figcraft", name: "FigCraft" })], []);
        expect(cards[0].badge).toBe("catalog_only");
        expect(cards[0].package).toBeNull();
    });

    it("marks catalog-only when package is null", () => {
        const cards = mergeGalleryCards([gallery({ id: "figcraft", name: "FigCraft" })], []);
        expect(cards).toHaveLength(1);
        expect(cards[0].badge).toBe("catalog_only");
    });

    it("marks available when package is present", () => {
        const cards = mergeGalleryCards(
            [
                gallery({
                    id: "figcraft",
                    name: "FigCraft",
                    package: {
                        url: "https://example.com/figcraft.app",
                        sha256: "a".repeat(64),
                    },
                }),
            ],
            [],
        );
        expect(cards[0].badge).toBe("available");
    });

    it("marks a matching macOS package available", () => {
        const cards = mergeGalleryCards(
            [
                gallery({
                    id: "figcraft",
                    name: "FigCraft",
                    package: {
                        url: "https://example.com/figcraft-macos.app.zip",
                        sha256: "a".repeat(64),
                        platforms: ["macos-aarch64"],
                    },
                }),
            ],
            [],
            "macos-aarch64",
        );
        expect(cards[0].badge).toBe("available");
    });

    it("marks a Windows-only package unsupported on macOS", () => {
        const cards = mergeGalleryCards(
            [
                gallery({
                    id: "figcraft",
                    name: "FigCraft",
                    package: {
                        url: "https://example.com/figcraft-windows.app.zip",
                        sha256: "a".repeat(64),
                        platforms: ["windows-x86_64"],
                    },
                }),
            ],
            [],
            "macos-aarch64",
        );
        expect(cards[0].badge).toBe("unsupported");
    });

    it("keeps packages without platform metadata available", () => {
        const cards = mergeGalleryCards(
            [
                gallery({
                    id: "figcraft",
                    name: "FigCraft",
                    package: {
                        url: "https://example.com/figcraft.app.zip",
                        sha256: "a".repeat(64),
                    },
                }),
            ],
            [],
            "macos-aarch64",
        );
        expect(cards[0].badge).toBe("available");
    });

    it("does not offer an incompatible update but keeps the installed app", () => {
        const cards = mergeGalleryCards(
            [
                gallery({
                    id: "figcraft",
                    name: "FigCraft",
                    latest_version: "0.18.2",
                    package: {
                        url: "https://example.com/figcraft-windows.app.zip",
                        sha256: "a".repeat(64),
                        platforms: ["windows-x86_64"],
                    },
                }),
            ],
            [installed({ id: "figcraft", name: "FigCraft", installed_version: "0.18.1" })],
            "macos-aarch64",
        );
        expect(cards[0].badge).toBe("unsupported");
        expect(cards[0].installed?.id).toBe("figcraft");
    });

    it("appends local-only builtins", () => {
        const cards = mergeGalleryCards(
            [gallery({ id: "figcraft", name: "FigCraft" })],
            [installed({ id: "doc", name: "Docs", builtin: true })],
        );
        expect(cards.map((c) => c.id)).toEqual(["figcraft", "doc"]);
        expect(cards[1].badge).toBe("builtin");
    });

    it("does not offer Update when the local install is newer than the catalog", () => {
        const cards = mergeGalleryCards(
            [gallery({ id: "figcraft", name: "FigCraft", latest_version: "0.18.1" })],
            [
                installed({
                    id: "figcraft",
                    name: "FigCraft (ACowork)",
                    installed_version: "0.18.2",
                }),
            ],
        );
        expect(cards[0].badge).toBe("installed");
    });

    it("offers Update only when the catalog version is newer", () => {
        const cards = mergeGalleryCards(
            [gallery({ id: "figcraft", name: "FigCraft", latest_version: "0.18.2" })],
            [installed({ id: "figcraft", name: "FigCraft", installed_version: "0.18.1" })],
        );
        expect(cards[0].badge).toBe("update");
    });
});

describe("catalogVersionIsNewer", () => {
    it("treats 0.18.2 as newer than 0.18.1", () => {
        expect(catalogVersionIsNewer("0.18.2", "0.18.1")).toBe(true);
        expect(catalogVersionIsNewer("0.18.1", "0.18.2")).toBe(false);
        expect(catalogVersionIsNewer("0.18.2", "0.18.2")).toBe(false);
    });
});

describe("filterGalleryCards", () => {
    it("filters by publisher and summary", () => {
        const cards = mergeGalleryCards(
            [
                gallery({ id: "a", name: "Alpha", summary: "design tool" }),
                gallery({ id: "b", name: "Beta", summary: "notes" }),
            ],
            [],
        );
        expect(filterGalleryCards(cards, "design").map((c) => c.id)).toEqual(["a"]);
    });
});

describe("galleryAttributionLinks", () => {
    it("drops a homepage that repeats the repository and keeps a distinct upstream", () => {
        expect(
            galleryAttributionLinks({
                repository: "https://github.com/acowork/figcraft-app",
                homepage: "https://github.com/acowork/figcraft-app",
                upstream: "https://github.com/storytold/figcraft",
            }),
        ).toEqual([
            { kind: "repository", href: "https://github.com/acowork/figcraft-app" },
            { kind: "upstream", href: "https://github.com/storytold/figcraft" },
        ]);
    });

    it("does not treat an upstream product site as the listing homepage", () => {
        expect(
            galleryAttributionLinks({
                repository: "https://github.com/acowork/figcraft-app",
                homepage: "https://github.com/acowork/figcraft-app",
                upstream: "https://getartcraft.com/apps/figcraft",
            }).map((l) => l.kind),
        ).toEqual(["repository", "upstream"]);
    });
});

describe("installedCards", () => {
  it("keeps only the cards that have a local install", () => {
    const cards = mergeGalleryCards(
      [gallery({ id: "a", name: "Alpha" }), gallery({ id: "b", name: "Beta" })],
      [installed({ id: "b", name: "Beta" })],
    );
    expect(installedCards(cards).map((c) => c.id)).toEqual(["b"]);
  });

  it("puts built-ins first, then sorts the rest by display name", () => {
    // Built-ins ship with the runtime, so a fresh machine has exactly those;
    // catalog order is the publisher's and must not reshuffle the user's shelf.
    const cards = mergeGalleryCards(
      [
        gallery({ id: "zulu", name: "Zulu" }),
        gallery({ id: "alpha", name: "Alpha" }),
        gallery({ id: "pm", name: "PM" }),
      ],
      [
        installed({ id: "zulu", name: "Zulu" }),
        installed({ id: "alpha", name: "Alpha" }),
        installed({ id: "pm", name: "PM", builtin: true }),
        installed({ id: "doc", name: "DOC", builtin: true }),
      ],
    );
    expect(installedCards(cards).map((c) => c.id)).toEqual(["doc", "pm", "alpha", "zulu"]);
  });

  it("returns an empty shelf for a cold machine, without mutating the input", () => {
    const cards = mergeGalleryCards([gallery({ id: "a", name: "Alpha" })], []);
    expect(installedCards(cards)).toEqual([]);
    expect(cards.map((c) => c.id)).toEqual(["a"]);
  });
});
