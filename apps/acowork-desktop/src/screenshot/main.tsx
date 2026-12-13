import { createRoot } from "react-dom/client";
import { ScreenshotOverlayApp } from "./ScreenshotOverlayApp";

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(<ScreenshotOverlayApp />);
}
