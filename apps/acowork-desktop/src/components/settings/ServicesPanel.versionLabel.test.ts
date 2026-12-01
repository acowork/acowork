/**
 * The `v` prefix belongs to versions only. A sentinel ("mixed" — the fleet's
 * versions disagree — or "broker", which the MQTT row reports itself as) must
 * not be prefixed: the panel renders this string verbatim, so a naive `v{…}`
 * reads `vmixed` to the user.
 */
import { describe, expect, it } from "vitest";
import { versionLabel } from "./ServicesPanel";

describe("versionLabel", () => {
  it("prefixes a real version", () => {
    expect(versionLabel("0.1.1")).toBe("v0.1.1");
    expect(versionLabel("10.0.0-rc1")).toBe("v10.0.0-rc1");
  });

  it("leaves sentinels alone", () => {
    expect(versionLabel("mixed")).toBe("mixed");
    expect(versionLabel("broker")).toBe("broker");
    expect(versionLabel("unknown")).toBe("unknown");
    expect(versionLabel("—")).toBe("—");
  });
});