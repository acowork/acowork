/**
 * `waitForAppReady` — the poll that keeps a post-install surface from freezing
 * the Gateway's "starting" answer. The `list` seam keeps it off the network.
 */
import { describe, expect, it, vi } from "vitest";
import { waitForAppReady } from "./appStatusWait";
import type { AppDto } from "./apps-api";

function app(id: string, status: string): AppDto {
    return {
        id,
        name: id,
        version: "1.0.0",
        description: "",
        icon: "",
        builtin: false,
        status,
    } as AppDto;
}

describe("waitForAppReady", () => {
    it("answers on the first read when the process is already up", async () => {
        const list = vi.fn(async () => [app("pdfcraft", "ready")]);
        await expect(waitForAppReady("pdfcraft", { list, intervalMs: 0 })).resolves.toBe(true);
        expect(list).toHaveBeenCalledTimes(1);
    });

    it("polls past 'starting' until the Gateway reports ready", async () => {
        let reads = 0;
        const list = vi.fn(async () => {
            reads += 1;
            return [app("pdfcraft", reads < 3 ? "starting" : "ready")];
        });
        await expect(
            waitForAppReady("pdfcraft", { list, intervalMs: 0, attempts: 5 }),
        ).resolves.toBe(true);
        expect(reads).toBe(3);
    });

    it("gives up after the attempt budget instead of polling for ever", async () => {
        const list = vi.fn(async () => [app("pdfcraft", "starting")]);
        await expect(
            waitForAppReady("pdfcraft", { list, intervalMs: 0, attempts: 3 }),
        ).resolves.toBe(false);
        expect(list).toHaveBeenCalledTimes(3);
    });

    it("stops at once when the app is gone (uninstalled meanwhile)", async () => {
        const list = vi.fn(async () => []);
        await expect(waitForAppReady("pdfcraft", { list, intervalMs: 0 })).resolves.toBe(false);
        expect(list).toHaveBeenCalledTimes(1);
    });

    it("spends an attempt on a failed read and keeps going", async () => {
        const list = vi
            .fn<() => Promise<AppDto[]>>()
            .mockRejectedValueOnce(new Error("gateway busy"))
            .mockResolvedValue([app("pdfcraft", "ready")]);
        await expect(
            waitForAppReady("pdfcraft", { list, intervalMs: 0, attempts: 4 }),
        ).resolves.toBe(true);
        expect(list).toHaveBeenCalledTimes(2);
    });

    it("honours an abort without touching the list", async () => {
        const controller = new AbortController();
        controller.abort();
        const list = vi.fn(async () => [app("pdfcraft", "ready")]);
        await expect(
            waitForAppReady("pdfcraft", { list, signal: controller.signal }),
        ).resolves.toBe(false);
        expect(list).not.toHaveBeenCalled();
    });
});