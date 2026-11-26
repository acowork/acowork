import { beforeEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.hoisted(() => vi.fn());

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));

import {
    formatPlatformTokens,
    isPackageCompatible,
    loadCurrentPlatformToken,
} from "./appPlatform";

describe("app platform compatibility", () => {
    beforeEach(() => {
        invokeMock.mockReset();
    });

    it("accepts a package for the current platform", () => {
        expect(isPackageCompatible(["macos-aarch64"], "macos-aarch64")).toBe(true);
        expect(isPackageCompatible(["windows-x86_64", "macos-aarch64"], "macos-aarch64")).toBe(true);
    });

    it("rejects a package that only supports another platform", () => {
        expect(isPackageCompatible(["windows-x86_64"], "macos-aarch64")).toBe(false);
    });

    it("keeps legacy packages compatible when metadata or the host token is unknown", () => {
        expect(isPackageCompatible(undefined, "macos-aarch64")).toBe(true);
        expect(isPackageCompatible([], "macos-aarch64")).toBe(true);
        expect(isPackageCompatible(["windows-x86_64"], null)).toBe(true);
    });

    it("formats known platform tokens and preserves unknown ones", () => {
        expect(formatPlatformTokens(["macos-aarch64", "windows-x86_64"])).toBe(
            "macOS (Apple Silicon), Windows (x64)",
        );
        expect(formatPlatformTokens(["future-os-riscv64"])).toBe("future-os-riscv64");
        expect(formatPlatformTokens(null)).toBe("—");
    });

    it("caches the Tauri platform lookup", async () => {
        invokeMock.mockResolvedValue("macos-aarch64");
        await expect(loadCurrentPlatformToken()).resolves.toBe("macos-aarch64");
        await expect(loadCurrentPlatformToken()).resolves.toBe("macos-aarch64");
        expect(invokeMock).toHaveBeenCalledTimes(1);
        expect(invokeMock).toHaveBeenCalledWith("get_current_platform_token");
    });
});
