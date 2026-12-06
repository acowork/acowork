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
    // Cap the pool. Vitest defaults to one worker per logical CPU, and every
    // worker is a full V8 isolate + jsdom window (~150 MB), so a 16-core box
    // starts 16 processes that peg every core at 100% and grow a 2.3 GB node
    // parent. This suite is CPU-bound (transform + jsdom), so throughput does
    // not grow past a handful of workers — 4 finishes the suite in the same
    // wall time without taking the machine hostage.
    // ponytail: a fixed 4, not `os.cpus() / 2` — a machine-dependent cap makes
    // a timing-sensitive suite impossible to compare across runs; raise it here
    // if CI gets measurably slower.
    poolOptions: { threads: { minThreads: 1, maxThreads: 4 } },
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
