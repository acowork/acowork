import { describe, expect, it } from "vitest";
import { Monitor, Smartphone } from "lucide-react";
import { nodePlatformIcon, nodePlatformSummary } from "./nodePlatform";
import type { NodeInfo } from "../../lib/types";

/** Only the fields nodePlatform reads are set; the rest of NodeInfo is
 *  irrelevant to platform presentation. */
const node = (over: Partial<NodeInfo>): NodeInfo =>
  ({ node_id: "n-1", online: true, capabilities: [], ...over }) as NodeInfo;

describe("nodePlatformIcon", () => {
  it("gives a phone node the handheld glyph and a desktop node the monitor", () => {
    expect(nodePlatformIcon("android")).toBe(Smartphone);
    expect(nodePlatformIcon("ios")).toBe(Smartphone);
    expect(nodePlatformIcon("windows")).toBe(Monitor);
    expect(nodePlatformIcon("linux")).toBe(Monitor);
  });

  it("falls back to the monitor when the platform is unknown", () => {
    // A non-manager caller gets no `os` at all (ADR-087 D5), and a Gateway
    // older than the field sends none either.
    expect(nodePlatformIcon(undefined)).toBe(Monitor);
    expect(nodePlatformIcon("")).toBe(Monitor);
  });
});

describe("nodePlatformSummary", () => {
  it("reads model, then OS + version, then arch", () => {
    expect(
      nodePlatformSummary(
        node({ device_model: "HUAWEI BLA-AL00", os: "android", os_version: "9", arch: "aarch64" }),
      ),
    ).toBe("HUAWEI BLA-AL00 · Android 9 · aarch64");
  });

  it("drops the parts the node does not report instead of leaving gaps", () => {
    // The desktop node reports no os_version / device_model at all.
    expect(nodePlatformSummary(node({ os: "windows", arch: "x86_64" }))).toBe("Windows · x86_64");
    expect(nodePlatformSummary(node({ os: "android" }))).toBe("Android");
    expect(nodePlatformSummary(node({}))).toBe("");
    expect(nodePlatformSummary(undefined)).toBe("");
  });
});
