import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";
import path from "path";

export default defineConfig({
  plugins: [react()],
  test: {
    environment: "jsdom",
    globals: true,
    // The default `forks` pool throws away the transformed module graph between
    // files, so every one of the ~480 files re-transforms its whole import
    // graph (collect was 2/3 of all summed work) on top of a fresh jsdom window.
    // threads keeps the graph in-process: measured on the same 100 files,
    // 55.9s -> 28.5s, identical pass/fail.
    pool: "threads",
    setupFiles: ["./src/test/setup.ts"],
    include: ["src/**/*.test.{ts,tsx}"],
    // themePacks.ts reads `?raw` text of themes/*.css to derive each pack's
    // preview hue. Vitest stubs CSS imports by default, which would hand it
    // empty strings and silently null every hue.
    css: true,
  },
  resolve: {
    alias: {
      "@": path.resolve(__dirname, "./src"),
    },
  },
});
