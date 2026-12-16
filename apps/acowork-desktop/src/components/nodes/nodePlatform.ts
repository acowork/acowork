/**
 * Platform presentation for a node — which glyph a node row shows and the
 * one-line device description the node settings dialog / Settings node list
 * render.
 *
 * One module on purpose: the icon and the text beside it must never
 * disagree about what the node is, so both read the same `NodeInfo` fields.
 * `os_version` / `device_model` are display-only and only the Android node
 * reports them (the desktop node leaves them blank); a non-manager caller
 * gets neither them nor `os` (ADR-087 D5), which is why absence has to fall
 * back to the neutral desktop glyph rather than to "unknown device".
 */
import { Monitor, Smartphone, type LucideIcon } from "lucide-react";
import type { NodeInfo } from "../../lib/types";

/** OS tokens that mean "this node runs on a handheld". */
const MOBILE_OS = new Set(["android", "ios", "ipados"]);

/** Display spelling of `std::env::consts::OS` tokens we know. */
const OS_LABEL: Record<string, string> = {
  windows: "Windows",
  macos: "macOS",
  linux: "Linux",
  android: "Android",
  ios: "iOS",
  ipados: "iPadOS",
};

/** Glyph for a node row. Missing `os` (non-manager, or a Gateway predating
 *  the field) falls back to the desktop monitor. */
export function nodePlatformIcon(os?: string): LucideIcon {
  return os && MOBILE_OS.has(os.toLowerCase()) ? Smartphone : Monitor;
}

/**
 * "BLA-AL00 · Android 9 · aarch64" — the parts the node actually reports, in
 * the order a human reads them. Empty string when it reports none.
 */
export function nodePlatformSummary(node?: NodeInfo | null): string {
  if (!node) return "";
  const osName = node.os ? (OS_LABEL[node.os] ?? node.os) : "";
  const os = [osName, node.os_version].filter(Boolean).join(" ");
  return [node.device_model, os, node.arch].filter(Boolean).join(" · ");
}
