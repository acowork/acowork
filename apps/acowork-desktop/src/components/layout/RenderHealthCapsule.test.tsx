/**
 * The title-bar capsule is the short verdict: it appears only while the
 * render-health monitor is on, and it turns red on a storm.
 */
import { describe, it, expect, beforeEach } from "vitest";
import { act, render, screen } from "@testing-library/react";
import i18n from "../../i18n";
import {
  publishRenderHealth,
  resetRenderHealth,
} from "../../lib/renderHealth";
import { RenderHealthCapsule } from "./RenderHealthCapsule";

describe("RenderHealthCapsule", () => {
  beforeEach(() => {
    resetRenderHealth();
  });

  it("renders nothing while the monitor is off", () => {
    render(<RenderHealthCapsule />);
    expect(screen.queryByTestId("render-health-capsule")).toBeNull();
  });

  it("shows the normal verdict once the monitor is on", () => {
    render(<RenderHealthCapsule />);
    act(() => {
      publishRenderHealth({ enabled: true, commitsPerSec: 3, worstCommitMs: 8 });
    });
    expect(screen.getByTestId("render-health-capsule")).toBeTruthy();
    expect(screen.getByText(i18n.t("settings.renderHealthNormal"))).toBeTruthy();
  });

  it("flags a render storm", () => {
    render(<RenderHealthCapsule />);
    act(() => {
      publishRenderHealth({
        enabled: true,
        commitsPerSec: 120,
        worstCommitMs: 88,
        storm: true,
        stormWindows: 1,
      });
    });
    expect(screen.getByText(i18n.t("settings.renderHealthStorm"))).toBeTruthy();
  });
});
