/**
 * The host-side half of the `openRequest` hand-over (ADR-116).
 *
 * Two mappings carry the risk here: `<input accept>` → native dialog filters,
 * and the dialog's answer → a name the app may show. The first decides which
 * files a user can even see; the second is the only place a Windows path gets
 * shortened, and getting it wrong hands the app `C:\Users\…\a.figcraft` as a
 * document name.
 */

import { describe, it, expect, vi, beforeEach } from "vitest";
import { dialogFiltersFromAccept, hostPathBaseName, pickHostFile } from "./hostFilePicker";
import { invoke } from "@tauri-apps/api/core";

const h = vi.hoisted(() => ({ open: vi.fn() }));

vi.mock("@tauri-apps/plugin-dialog", () => ({ open: h.open }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

const mockedInvoke = vi.mocked(invoke);

beforeEach(() => {
    h.open.mockReset();
    mockedInvoke.mockReset();
});

describe("dialogFiltersFromAccept", () => {
    it("maps dotted extensions to native filter extensions", () => {
        expect(dialogFiltersFromAccept(".figcraft,.json", "FigCraft")).toEqual([
            { name: "FigCraft", extensions: ["figcraft", "json"] },
        ]);
    });

    it("drops what a native filter cannot express instead of guessing", () => {
        // `image/*` has no extension equivalent; inventing one would hide files
        // the app accepts. Dropping it leaves them visible.
        expect(dialogFiltersFromAccept("image/*")).toBeUndefined();
        expect(dialogFiltersFromAccept(".png,image/*")).toEqual([
            { name: "Files", extensions: ["png"] },
        ]);
    });

    it("leaves the dialog unrestricted with nothing declared", () => {
        expect(dialogFiltersFromAccept(undefined)).toBeUndefined();
        expect(dialogFiltersFromAccept("")).toBeUndefined();
    });

    it("normalises case, spacing and repeats", () => {
        expect(dialogFiltersFromAccept(" .FIG , .fig ,.json ")).toEqual([
            { name: "Files", extensions: ["fig", "json"] },
        ]);
    });
});

describe("hostPathBaseName", () => {
    it("takes the last segment of a Windows path", () => {
        expect(hostPathBaseName("C:\\Users\\me\\Desktop\\Mobileapp.figcraft")).toBe(
            "Mobileapp.figcraft",
        );
    });

    it("takes the last segment of a POSIX path", () => {
        expect(hostPathBaseName("/Users/me/Mobileapp.figcraft")).toBe("Mobileapp.figcraft");
    });
});

describe("pickHostFile", () => {
    it("reads the picked file and hands back its name and bytes", async () => {
        h.open.mockResolvedValue("/Users/me/Desktop/Mobileapp.figcraft");
        mockedInvoke.mockResolvedValue(new Uint8Array([80, 75, 3, 4]).buffer);

        const picked = await pickHostFile({ accept: ".figcraft" });

        expect(h.open).toHaveBeenCalledWith({
            multiple: false,
            filters: [{ name: "Files", extensions: ["figcraft"] }],
        });
        expect(mockedInvoke).toHaveBeenCalledWith("read_host_file_bytes", {
            filePath: "/Users/me/Desktop/Mobileapp.figcraft",
        });
        expect(picked?.name).toBe("Mobileapp.figcraft");
        expect(Array.from(picked?.bytes ?? [])).toEqual([80, 75, 3, 4]);
    });

    it("treats a dismissed dialog as no file, not as a failure", async () => {
        h.open.mockResolvedValue(null);
        expect(await pickHostFile({ accept: ".figcraft" })).toBeNull();
        expect(mockedInvoke).not.toHaveBeenCalled();
    });

    it("passes a read failure up so the host can say why", async () => {
        h.open.mockResolvedValue("/Users/me/Desktop/gone.figcraft");
        mockedInvoke.mockRejectedValue(new Error("Failed to read"));
        await expect(pickHostFile()).rejects.toThrow("Failed to read");
    });
});
