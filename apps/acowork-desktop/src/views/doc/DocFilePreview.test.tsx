/**
 * Self-check for `DocFilePreview` — 文档库导入条目的预览分派。
 *
 * Craft-claimed formats open in the left-nav hosted app (not an embedded
 * VisualAppPreview). Built-in viewers remain the fallback.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen } from "@testing-library/react";

const h = vi.hoisted(() => ({
  listApps: vi.fn(),
}));

vi.mock("../../lib/apps-api", () => ({ listApps: h.listApps }));
vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("../../hooks/useWorkspaceFileBlob", () => ({
  useWorkspaceFileBlob: () => ({
    blob: null,
    blobUrl: null,
    mime: null,
    loading: false,
    error: null,
    retry: vi.fn(),
  }),
}));
vi.mock("./DocOpenInHostedApp", () => ({
  DocOpenInHostedApp: ({ app, entry }: { app: { id: string }; entry: { docId: string } }) => (
    <div data-testid="open-in-hosted">{`${app.id}|${entry.docId}`}</div>
  ),
}));
vi.mock("../../components/editor/documentViewer", () => ({
  renderDocumentViewer: () => <div data-testid="builtin-viewer" />,
}));

import { DocFilePreview } from "./DocFilePreview";

const WORDCRAFT = {
  id: "wordcraft",
  name: "WordCraft",
  enabled: true,
  canvas_kind: "visual",
  canvas_extensions: ["docx"],
  nav_order: 1,
};

const ENTRY = {
  docId: "doc-7",
  path: "研发/季度报告.docx",
  name: "季度报告",
  ext: "docx",
};

beforeEach(() => {
  h.listApps.mockReset();
});

describe("DocFilePreview", () => {
  it("hands a docx to the left-nav hosted app — not an embedded preview", async () => {
    h.listApps.mockResolvedValue([WORDCRAFT]);
    render(<DocFilePreview entry={ENTRY} />);
    const pane = await screen.findByTestId("open-in-hosted");
    expect(pane.textContent).toBe("wordcraft|doc-7");
    expect(screen.queryByTestId("builtin-viewer")).toBeNull();
  });

  it("falls back to the built-in viewer when no app claims the format", async () => {
    h.listApps.mockResolvedValue([]);
    render(<DocFilePreview entry={ENTRY} />);
    expect(await screen.findByTestId("builtin-viewer")).toBeTruthy();
    expect(screen.queryByTestId("open-in-hosted")).toBeNull();
  });

  it("ignores a disabled app, even with the extension declared", async () => {
    h.listApps.mockResolvedValue([{ ...WORDCRAFT, enabled: false }]);
    render(<DocFilePreview entry={ENTRY} />);
    expect(await screen.findByTestId("builtin-viewer")).toBeTruthy();
    expect(screen.queryByTestId("open-in-hosted")).toBeNull();
  });
});
