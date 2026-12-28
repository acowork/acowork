import type { Theme, ControlRadius, CardStyle } from "./types";

/** The fixed loopback address of a Desktop-spawned Gateway. It is also the
 *  first entry in the server-address list — not a separate "local mode". */
export const DEFAULT_GATEWAY_URL = "http://127.0.0.1:19876";
export const DEFAULT_THEME: Theme = "system";
export const DEFAULT_FONT_SIZE = 0.875;
export const DEFAULT_LOG_LEVEL = "info";
export const DEFAULT_FRONTEND_LOG_LEVEL = "warn";
export const DEFAULT_CONTENT_WIDTH = 90;
/** clean-style: frosted glass retired — always fully opaque. */
export const DEFAULT_OPACITY = 1;
export const DEFAULT_ACCENT_COLOR = "#3b82f6";
/** Capsule is the machine default: the login surface reads the *unscoped*
 *  key (prefs are per-account), and it must not fall back to a style the
 *  signed-in surfaces abandoned. */
export const DEFAULT_CONTROL_RADIUS: ControlRadius = "pill";
export const DEFAULT_CARD_STYLE: CardStyle = "shadow";
export const DEFAULT_LOG_FILE_SIZE_MB = 10;
export const DEFAULT_LOG_FILE_COUNT = 20;
