import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { DocsTabBar } from "./DocsTabBar";

describe("DocsTabBar", () => {
  it("pins Explorer and lists open files with close", () => {
    const onSelectExplorer = vi.fn();
    const onSelectTab = vi.fn();
    const onCloseTab = vi.fn();
    render(
      <DocsTabBar
        explorerActive={false}
        openTabs={[
          { id: "doc-a", label: "Alpha" },
          { id: "doc-b", label: "Beta", dirty: true },
        ]}
        focusedTabId="doc-a"
        onSelectExplorer={onSelectExplorer}
        onSelectTab={onSelectTab}
        onCloseTab={onCloseTab}
      />,
    );
    expect(screen.getByTestId("docs-tab-bar")).toBeTruthy();
    fireEvent.click(screen.getByText("doc.explorerTab")); // i18n key → "Home"
    expect(onSelectExplorer).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByText("• Beta"));
    expect(onSelectTab).toHaveBeenCalledWith("doc-b");
    fireEvent.click(screen.getAllByLabelText("doc.closeFileTab")[0]!);
    expect(onCloseTab).toHaveBeenCalledWith("doc-a");
  });
});
