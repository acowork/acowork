import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.hoisted(() => vi.fn());
const fetchMock = vi.hoisted(() => vi.fn());

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
// The host read addresses the configured Gateway; pin it so this stays a unit
// test of the read and not of the settings store.
vi.mock("./config", () => ({ getGatewayUrl: () => "http://127.0.0.1:19876" }));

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

describe("host platform token", () => {
    // A resolved verdict is cached per Gateway URL, so each test needs its own
    // module instance: one test's answer must not decide another's verdict.
    beforeEach(() => {
        vi.resetModules();
        invokeMock.mockReset();
        fetchMock.mockReset();
        vi.stubGlobal("fetch", fetchMock);
    });

    afterEach(() => {
        vi.unstubAllGlobals();
    });

    /** One read against a module instance nobody else has resolved yet. */
    const fresh = async () => (await import("./appPlatform")).loadHostPlatformToken();

    it("reads the platform the Gateway would install for", async () => {
        fetchMock.mockResolvedValue({
            ok: true,
            json: async () => ({ platform_token: "macos-aarch64" }),
        });
        await expect(fresh()).resolves.toBe("macos-aarch64");
        expect(fetchMock).toHaveBeenCalledTimes(1);
        expect(String(fetchMock.mock.calls[0][0])).toBe("http://127.0.0.1:19876/api/status");
        // The Gateway's answer is the whole point: this machine is not asked.
        expect(invokeMock).not.toHaveBeenCalled();
    });

    it("caches a verdict across calls", async () => {
        fetchMock.mockResolvedValue({
            ok: true,
            json: async () => ({ platform_token: "linux-x86_64" }),
        });
        const { loadHostPlatformToken: load } = await import("./appPlatform");
        await expect(load()).resolves.toBe("linux-x86_64");
        await expect(load()).resolves.toBe("linux-x86_64");
        expect(fetchMock).toHaveBeenCalledTimes(1);
    });

    it("reports no verdict for a Gateway without the field", async () => {
        fetchMock.mockResolvedValue({ ok: true, json: async () => ({ version: "0.1.0" }) });
        await expect(fresh()).resolves.toBeNull();
        expect(invokeMock).not.toHaveBeenCalled();
    });

    it("retries a Gateway that had nothing to say", async () => {
        fetchMock.mockRejectedValueOnce(new Error("not up yet"));
        await expect(fresh()).resolves.toBeNull();
        fetchMock.mockResolvedValue({
            ok: true,
            json: async () => ({ platform_token: "macos-x86_64" }),
        });
        await expect(fresh()).resolves.toBe("macos-x86_64");
    });

    it("treats a non-2xx as no verdict", async () => {
        fetchMock.mockResolvedValue({ ok: false, status: 503, json: async () => ({}) });
        await expect(fresh()).resolves.toBeNull();
    });
});
