import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import type { Theme, GatewayMode, ControlRadius, CardStyle } from "../lib/types";
import {
  DEFAULT_GATEWAY_URL,
  DEFAULT_THEME,
  DEFAULT_FONT_SIZE,
  DEFAULT_LOG_LEVEL,
  DEFAULT_CONTENT_WIDTH,
  DEFAULT_OPACITY,
  DEFAULT_ACCENT_COLOR,
  DEFAULT_CONTROL_RADIUS,
  DEFAULT_CARD_STYLE,
  DEFAULT_LOG_FILE_SIZE_MB,
  DEFAULT_LOG_FILE_COUNT,
  DEFAULT_FRONTEND_LOG_LEVEL,
} from "../lib/defaults";
import {
  setLevel as setLoggerLevel,
  type LogLevel,
} from "../lib/logger";
import { log } from "../lib/logger";
import {
  deriveGatewayMode,
  hasHttpScheme,
  normalizeGatewayUrl,
} from "../lib/gatewayUrl";
import { useAuthStore } from "./authStore";
import { useConnectionStore } from "./connectionStore";
import { readPref, writePref, onScopeChange } from "../lib/prefsScope";
import {
  CUSTOM_ACCENT_ID,
  isCustomAccent,
  resolveAccentPreset,
  type AccentPreset,
} from "../lib/accentPresets";

/**
 * Push the connection config to the Rust backend so that:
 *   - All Tauri HTTP commands use the correct base URL
 *   - Rust knows whether spawning a local Gateway is allowed (derived mode)
 *   - An address change rebuilds the MQTT connection
 *
 * ADR-115: `mode` is derived from the URL by the caller, never persisted or
 * chosen by the user. Best-effort: errors are logged, never thrown — settings
 * persistence must not be blocked by a transient Tauri command failure.
 */
/** Keep the screenshot overlay selection chrome on the current highlight color.
 *  Overlay webview has its own profile (no shared localStorage), so Rust holds
 *  the hex and returns it with `screenshot_get_frame`. Best-effort. */
function pushAccentColorToRust(color: string): void {
  void invoke("screenshot_set_accent_color", { color }).catch((err) => {
    log.warn("Failed to push accent color to screenshot backend:", err);
  });
}

async function pushGatewayConfigToRust(mode: GatewayMode, url: string): Promise<void> {
  try {
    await invoke("set_gateway_config", {
      config: { mode, url },
    });
    try {
      await invoke("connect_mqtt");
    } catch {
      // Rust-side MQTT may not be booted yet (e.g. page reload before
      // the SplashScreen boot flow runs) — the boot path covers it.
    }
  } catch (err) {
    log.warn("Failed to push gateway config to Rust:", err);
  }
}

const STORAGE_KEY_THEME = "acowork-theme";
const STORAGE_KEY_FONT_SIZE = "acowork-font-size";
const STORAGE_KEY_LOG_LEVEL = "acowork-log-level";
const STORAGE_KEY_CONTENT_WIDTH = "acowork-content-width";
const STORAGE_KEY_OPACITY = "acowork-opacity";
const STORAGE_KEY_ACCENT_COLOR = "acowork-accent-color";
/** Corner radius mode of the control vocabulary — "rounded" | "pill". */
const STORAGE_KEY_CONTROL_RADIUS = "acowork-control-radius";
/** Card elevation — "flat" | "shadow" (see `applyCardStyle`). */
const STORAGE_KEY_CARD_STYLE = "acowork-card-style";
/** Last user-picked custom accent, kept separately from `acowork-accent-color`
 *  so selecting a shipped preset does not destroy it. */
const STORAGE_KEY_ACCENT_CUSTOM = "acowork-accent-custom";
/** The server address to connect to on the next launch. */
const STORAGE_KEY_GATEWAY_URL = "acowork-gateway-url";
const STORAGE_KEY_GATEWAY_URL_HISTORY = "acowork-gateway-url-history";
/** Last address that actually reached a connected Gateway. Shown first in
 *  the picker as the safe way back after a wrong address / wrong password. */
const STORAGE_KEY_LAST_GOOD_URL = "acowork-gateway-last-good-url";
/** Remote-mode auto-start of the local Node on Desktop launch (ADR-087 follow-up). */
const STORAGE_KEY_AUTO_START_LOCAL_NODE = "acowork-auto-start-local-node";

/** Max retained gateway URLs in localStorage. */
const GATEWAY_URL_HISTORY_MAX = 8;
const STORAGE_KEY_LOG_FILE_SIZE = "acowork-log-file-size";
const STORAGE_KEY_LOG_FILE_COUNT = "acowork-log-file-count";
const STORAGE_KEY_FRONTEND_LOG_LEVEL = "acowork-frontend-log-level";

/** Read current OS theme preference from matchMedia */
function readOsTheme(): "light" | "dark" {
  if (typeof window === "undefined" || !window.matchMedia) return "light";
  return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

/** Apply theme to DOM by toggling .dark class on <html>. */
function applyTheme(theme: Theme, osTheme: "light" | "dark") {
  const effective = theme === "system" ? osTheme : theme;
  document.documentElement.classList.toggle("dark", effective === "dark");
}

function applyFontSize(size: number) {
  document.documentElement.style.setProperty("--ui-font-size", `${size}rem`);
}

function applyContentWidth(width: number) {
  document.documentElement.style.setProperty("--content-max-width", `${width}%`);
}

/** Apply user-controlled opacity to the DOM. */
function applyOpacity(opacity: number) {
  document.documentElement.style.setProperty("--app-opacity", String(opacity));
}

/** Apply the control corner-radius mode to the DOM.
 *
 * Plain DOM state (a class on <html>), like theme packs — the actual
 * geometry lives in one `:root.radius-pill` block in globals.css, so the
 * setting never touches call-site `rounded*` utilities. */
function applyControlRadius(mode: ControlRadius) {
  document.documentElement.classList.toggle("radius-pill", mode === "pill");
}

/** Apply the card elevation style.
 *
 * Same plain-DOM shape as the radius mode: a class on <html>, with the rule
 * in globals.css (`:root.card-flat .card-lift`), so the setting never has to
 * reach into the components that draw a card. */
function applyCardStyle(style: CardStyle) {
  document.documentElement.classList.toggle("card-flat", style === "flat");
}

/** Apply accent preset to the DOM.
 *
 * Shipped presets set NO inline value: `:root.accent-{id}` in globals.css
 * supplies `--color-accent` and the glass tints, so a theme pack (whose CSS
 * loads after globals.css) may re-own the accent token. An inline value would
 * outrank every stylesheet and strand the accent outside theming. A custom
 * accent is the one case that must be inline — there is no CSS class for an
 * arbitrary hex — and it deliberately wins over any theme pack: the user
 * picked that exact colour. */
function applyAccentPreset(preset: AccentPreset) {
  const classList = document.documentElement.classList;
  for (const cls of Array.from(classList)) {
    if (cls.startsWith("accent-")) classList.remove(cls);
  }
  classList.add(`accent-${preset.id}`);

  const style = document.documentElement.style;
  if (preset.id === CUSTOM_ACCENT_ID) {
    style.setProperty("--color-accent", preset.hex);
    style.setProperty("--glass-tint-light", preset.glassTintLight);
    style.setProperty("--glass-tint-dark", preset.glassTintDark);
  } else {
    style.removeProperty("--color-accent");
    style.removeProperty("--glass-tint-light");
    style.removeProperty("--glass-tint-dark");
  }
}

function getPersistedTheme(): Theme {
  try {
    const stored = readPref(STORAGE_KEY_THEME);
    if (stored === "light" || stored === "dark" || stored === "system") return stored;
  } catch { }
  return DEFAULT_THEME;
}

function getPersistedFontSize(): number {
  try {
    const stored = readPref(STORAGE_KEY_FONT_SIZE);
    if (stored) {
      const val = parseFloat(stored);
      if (!isNaN(val) && val > 0) return val;
    }
  } catch { }
  return DEFAULT_FONT_SIZE;
}

function getPersistedLogLevel(): string {
  try {
    const stored = localStorage.getItem(STORAGE_KEY_LOG_LEVEL);
    if (stored) return stored;
  } catch { }
  return DEFAULT_LOG_LEVEL;
}

function getPersistedContentWidth(): number {
  try {
    const stored = readPref(STORAGE_KEY_CONTENT_WIDTH);
    if (stored) {
      const val = parseInt(stored, 10);
      if (!isNaN(val) && val >= 40 && val <= 100) return val;
    }
  } catch { }
  return DEFAULT_CONTENT_WIDTH;
}

function getPersistedOpacity(): number {
  // clean-style: opacity slider / frosted glass retired. Force 1 and
  // rewrite any legacy pref so hydrate never leaves a translucent tint.
  try {
    const stored = readPref(STORAGE_KEY_OPACITY);
    if (stored !== String(DEFAULT_OPACITY)) {
      writePref(STORAGE_KEY_OPACITY, String(DEFAULT_OPACITY));
    }
  } catch { }
  return DEFAULT_OPACITY;
}

function getPersistedControlRadius(): ControlRadius {
  // clean-style: capsule-only. Ignore a legacy "rounded" pref so hydrate
  // always lands on pill (UI no longer offers the dual-mode toggle).
  try {
    const stored = readPref(STORAGE_KEY_CONTROL_RADIUS);
    if (stored === "pill") return "pill";
    if (stored === "rounded") {
      writePref(STORAGE_KEY_CONTROL_RADIUS, "pill");
      return "pill";
    }
  } catch { }
  return DEFAULT_CONTROL_RADIUS;
}

function getPersistedCardStyle(): CardStyle {
  try {
    const stored = readPref(STORAGE_KEY_CARD_STYLE);
    if (stored === "flat" || stored === "shadow") return stored;
  } catch { }
  return DEFAULT_CARD_STYLE;
}

/** A `#rrggbb` in the exact shape `--color-accent` requires. */
function isAccentHex(value: string): boolean {
  return /^#[0-9a-fA-F]{6}$/.test(value);
}

function getPersistedAccentColor(): string {
  try {
    const stored = readPref(STORAGE_KEY_ACCENT_COLOR);
    if (stored && isAccentHex(stored)) return stored;
  } catch { }
  return DEFAULT_ACCENT_COLOR;
}

function getPersistedAccentCustom(): string | null {
  try {
    const stored = readPref(STORAGE_KEY_ACCENT_CUSTOM);
    if (!stored || !isAccentHex(stored)) return null;
    return isCustomAccent(stored) ? stored : null;
  } catch { }
  return null;
}

/** The address boot will connect to. Malformed / empty falls back to localhost. */
function getPersistedGatewayUrl(): string {
  try {
    const stored = normalizeGatewayUrl(localStorage.getItem(STORAGE_KEY_GATEWAY_URL) ?? "");
    if (stored) return stored;
  } catch { }
  return DEFAULT_GATEWAY_URL;
}

/** Read persisted gateway URL history (most-recent first). Deduplicates & caps. */
function getPersistedGatewayUrlHistory(): string[] {
  try {
    const stored = localStorage.getItem(STORAGE_KEY_GATEWAY_URL_HISTORY);
    if (!stored) return [];
    const arr = JSON.parse(stored);
    if (!Array.isArray(arr)) return [];
    const seen = new Set<string>();
    const out: string[] = [];
    for (const v of arr) {
      if (typeof v !== "string") continue;
      const t = normalizeGatewayUrl(v);
      if (!t || seen.has(t)) continue;
      seen.add(t);
      out.push(t);
      if (out.length >= GATEWAY_URL_HISTORY_MAX) break;
    }
    return out;
  } catch {
    return [];
  }
}

function getPersistedLastGoodUrl(): string | null {
  try {
    const stored = normalizeGatewayUrl(localStorage.getItem(STORAGE_KEY_LAST_GOOD_URL) ?? "");
    return stored || null;
  } catch {
    return null;
  }
}

/** Read persisted auto-start-local-node flag; default ON. */
function getPersistedAutoStartLocalNode(): boolean {
  try {
    const stored = localStorage.getItem(STORAGE_KEY_AUTO_START_LOCAL_NODE);
    if (stored !== null) return stored !== "false";
  } catch { }
  return true;
}

function getPersistedLogFileSizeMb(): number {
  try {
    const stored = localStorage.getItem(STORAGE_KEY_LOG_FILE_SIZE);
    if (stored) {
      const val = parseInt(stored, 10);
      if (!isNaN(val) && val >= 0) return val;
    }
  } catch { }
  return DEFAULT_LOG_FILE_SIZE_MB;
}

function getPersistedLogFileCount(): number {
  try {
    const stored = localStorage.getItem(STORAGE_KEY_LOG_FILE_COUNT);
    if (stored) {
      const val = parseInt(stored, 10);
      if (!isNaN(val) && val >= 0) return val;
    }
  } catch { }
  return DEFAULT_LOG_FILE_COUNT;
}

function getPersistedFrontendLogLevel(): LogLevel {
  const valid: LogLevel[] = ["trace", "debug", "info", "warn", "error", "off"];
  try {
    const stored = localStorage.getItem(STORAGE_KEY_FRONTEND_LOG_LEVEL);
    if (stored && valid.includes(stored as LogLevel)) return stored as LogLevel;
  } catch { }
  return DEFAULT_FRONTEND_LOG_LEVEL;
}

interface SettingsStore {
  theme: Theme;
  osTheme: "light" | "dark";
  fontSize: number;
  contentWidth: number;
  opacity: number;
  controlRadius: ControlRadius;
  cardStyle: CardStyle;
  accentColor: string;
  customAccent: string | null;

  /** The one user-facing connection setting: the Gateway server address. */
  gatewayUrl: string;
  /** Addresses that actually connected, most-recent first. */
  gatewayUrlHistory: string[];
  /** Last address that reached `connected`. Never a typo or a dead host. */
  lastGoodUrl: string | null;
  /**
   * DERIVED from `gatewayUrl`, never written by a UI control (ADR-136):
   * `local` ⇔ loopback, `relay` ⇔ https device domain, `remote` ⇔ anything
   * else. Kept in the store so the existing Rust/MQTT/ACL consumers have one
   * consistent verdict.
   */
  gatewayMode: GatewayMode;
  autoStartLocalNode: boolean;
  logLevel: string;
  logFileSizeMb: number;
  logFileCount: number;
  frontendLogLevel: LogLevel;

  setTheme: (theme: Theme) => void;
  setFontSize: (size: number) => void;
  setContentWidth: (width: number) => void;
  setOpacity: (opacity: number) => void;
  setControlRadius: (mode: ControlRadius) => void;
  setCardStyle: (style: CardStyle) => void;
  setAccentColor: (color: string) => void;
  /** Low-level address write for runtime auto-heal / boot retry. Does NOT
   *  restart the boot pipeline or drop the session. */
  setGatewayUrl: (url: string) => void;
  /** User picked a server address (login / setup / splash / settings).
   *  Clears the session and re-runs the whole connection pipeline. */
  switchGateway: (url: string) => Promise<void>;
  /**
   * ADR-134: ask the Gateway whether this connection reached it over the relay
   * (`/api/status.remote_origin`) and re-derive `gatewayMode` from that fact
   * instead of from the URL's shape. Best-effort: an unreachable Gateway (or
   * one predating the field) leaves the URL-derived guess in place.
   */
  reconcileGatewayModeFromServer: () => Promise<void>;
  /** Adopt the base_url Rust resolved after spawning a local Gateway. */
  adoptBootUrl: (url: string) => void;
  /** LRU-push + remember as last good. Called on a CONNECTED transition. */
  recordGatewayUrl: (url: string) => void;
  /** Forget every connection setting and reboot against localhost. */
  resetConnectionSettings: () => Promise<void>;
  setAutoStartLocalNode: (on: boolean) => void;
  setLogLevel: (level: string) => void;
  setLogFileSizeMb: (size: number) => void;
  setLogFileCount: (count: number) => void;
  setFrontendLogLevel: (level: LogLevel) => void;
}

export const useSettingsStore = create<SettingsStore>((set, get) => {
  const initialTheme = getPersistedTheme();
  const initialOsTheme = readOsTheme();
  const initialFontSize = getPersistedFontSize();
  const initialLogLevel = getPersistedLogLevel();
  const initialFrontendLogLevel = getPersistedFrontendLogLevel();
  const initialOpacity = getPersistedOpacity();
  const initialControlRadius = getPersistedControlRadius();
  const initialCardStyle = getPersistedCardStyle();
  const initialContentWidth = getPersistedContentWidth();
  const initialAccentColor = getPersistedAccentColor();
  const initialCustomAccent = getPersistedAccentCustom();
  const initialGatewayUrl = getPersistedGatewayUrl();

  applyTheme(initialTheme, initialOsTheme);
  applyFontSize(initialFontSize);
  applyOpacity(initialOpacity);
  applyControlRadius(initialControlRadius);
  applyCardStyle(initialCardStyle);
  applyContentWidth(initialContentWidth);
  applyAccentPreset(resolveAccentPreset(initialAccentColor));
  // NOT `pushAccentColorToRust` here: this block runs at module evaluation,
  // and a Tauri `invoke` then lands before any test's hoisted `vi.mock`
  // factory has initialised its spy — importing this store would break every
  // suite that mocks `@tauri-apps/api/core`. `main.tsx` calls
  // `syncScreenshotAccent()` once the webview is alive instead.
  setLoggerLevel(initialFrontendLogLevel);

  if (typeof window !== "undefined" && window.matchMedia) {
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const handleChange = (e: MediaQueryListEvent) => {
      const nextOsTheme: "light" | "dark" = e.matches ? "dark" : "light";
      const current = get();
      if (current.osTheme === nextOsTheme) return;
      const applyNeeded = current.theme === "system";
      set({ osTheme: nextOsTheme });
      if (applyNeeded) applyTheme(current.theme, nextOsTheme);
    };
    if (mq.addEventListener) {
      mq.addEventListener("change", handleChange);
    } else if ((mq as any).addListener) {
      (mq as any).addListener(handleChange);
    }
  }

  /**
   * The single choke point for an address change: normalize, derive the
   * mode, persist, push to Rust, and (optionally) re-validate the session.
   * `notifyAuth` is false for user-driven switches because those restart
   * the boot pipeline, which re-runs `authStore.init()` anyway.
   *
   * Returns `true` when the address was committed. Callers that own a form
   * (`GatewayAddressPicker`, the relay entry) use the `false` answer to keep
   * a bad value visible instead of pretending it was saved.
   */
  const commitGatewayUrl = (raw: string, notifyAuth: boolean): boolean => {
    const url = normalizeGatewayUrl(raw) || DEFAULT_GATEWAY_URL;
    // An address with no http(s) scheme is not a Gateway URL — it is a host
    // that `fetch`/`base_url` can never resolve. Persisting one would make
    // the NEXT launch start by trying an address that cannot work, so the
    // store (the final line of defence) refuses it outright rather than
    // letting each caller remember to validate.
    if (!hasHttpScheme(url)) {
      log.warn("[settings] refusing a scheme-less Gateway address:", raw);
      return false;
    }
    const oldUrl = get().gatewayUrl;
    const mode = deriveGatewayMode(url);
    try { localStorage.setItem(STORAGE_KEY_GATEWAY_URL, url); } catch { }
    set({ gatewayUrl: url, gatewayMode: mode });
    void pushGatewayConfigToRust(mode, url);
    if (notifyAuth && oldUrl !== url) {
      void useAuthStore.getState().onGatewayUrlChanged(url, oldUrl);
    }
    return true;
  };

  /** Clearing the session is mandatory: tokens are signed by one Gateway. */
  const dropSessionAndReboot = (): void => {
    useAuthStore.getState().clearLocalSession();
    useConnectionStore.getState().restart();
  };

  return {
    theme: initialTheme,
    osTheme: initialOsTheme,
    fontSize: initialFontSize,
    contentWidth: initialContentWidth,
    opacity: initialOpacity,
    controlRadius: initialControlRadius,
    cardStyle: initialCardStyle,
    accentColor: initialAccentColor,
    customAccent: initialCustomAccent,
    gatewayUrl: initialGatewayUrl,
    gatewayUrlHistory: getPersistedGatewayUrlHistory(),
    lastGoodUrl: getPersistedLastGoodUrl(),
    gatewayMode: deriveGatewayMode(initialGatewayUrl),
    autoStartLocalNode: getPersistedAutoStartLocalNode(),
    logLevel: initialLogLevel,
    logFileSizeMb: getPersistedLogFileSizeMb(),
    logFileCount: getPersistedLogFileCount(),
    frontendLogLevel: initialFrontendLogLevel,

    setTheme: (theme) => {
      applyTheme(theme, get().osTheme);
      writePref(STORAGE_KEY_THEME, theme);
      set({ theme });
    },

    setFontSize: (fontSize) => {
      applyFontSize(fontSize);
      writePref(STORAGE_KEY_FONT_SIZE, String(fontSize));
      set({ fontSize });
    },

    setContentWidth: (contentWidth) => {
      applyContentWidth(contentWidth);
      writePref(STORAGE_KEY_CONTENT_WIDTH, String(contentWidth));
      set({ contentWidth });
    },

    setOpacity: (opacity) => {
      applyOpacity(opacity);
      writePref(STORAGE_KEY_OPACITY, String(opacity));
      set({ opacity });
    },

    setControlRadius: (controlRadius) => {
      applyControlRadius(controlRadius);
      writePref(STORAGE_KEY_CONTROL_RADIUS, controlRadius);
      set({ controlRadius });
    },

    setCardStyle: (cardStyle) => {
      applyCardStyle(cardStyle);
      writePref(STORAGE_KEY_CARD_STYLE, cardStyle);
      set({ cardStyle });
    },

    setAccentColor: (accentColor) => {
      const value = isAccentHex(accentColor) ? accentColor : DEFAULT_ACCENT_COLOR;
      applyAccentPreset(resolveAccentPreset(value));
      writePref(STORAGE_KEY_ACCENT_COLOR, value);
      const custom = isCustomAccent(value) ? value : get().customAccent;
      if (isCustomAccent(value)) writePref(STORAGE_KEY_ACCENT_CUSTOM, value);
      pushAccentColorToRust(value);
      set({ accentColor: value, customAccent: custom });
    },

    setGatewayUrl: (url) => commitGatewayUrl(url, true),

    reconcileGatewayModeFromServer: async () => {
      const url = get().gatewayUrl;
      try {
        // Bounded: `bootGateway` awaits this, so an unreachable address must
        // fail fast instead of holding the splash for the OS connect timeout.
        const resp = await fetch(`${url}/api/status`, {
          signal: AbortSignal.timeout(3000),
        });
        if (!resp.ok) return;
        const body = (await resp.json()) as { remote_origin?: boolean };
        if (typeof body.remote_origin !== "boolean") return;
        const mode = deriveGatewayMode(url, body.remote_origin);
        if (mode === get().gatewayMode) return;
        set({ gatewayMode: mode });
        await pushGatewayConfigToRust(mode, url);
      } catch {
        // Gateway not up yet / unreachable: the URL-derived mode stands.
      }
    },

    switchGateway: async (url) => {
      // Empty input is a user mistake, not a request to go back to the
      // default: `commitGatewayUrl` falls back to `DEFAULT_GATEWAY_URL` so the
      // store is never address-less, and swallowing an empty switch here is
      // what keeps that fallback out of user-driven paths.
      if (!normalizeGatewayUrl(url)) return;
      // A refused address must not reboot: that would drop the session and
      // re-run the boot pipeline against the address we just rejected.
      if (!commitGatewayUrl(url, false)) return;
      dropSessionAndReboot();
    },

    adoptBootUrl: (url) => {
      if (!normalizeGatewayUrl(url)) return;
      commitGatewayUrl(url, false);
    },

    recordGatewayUrl: (url) => {
      const t = normalizeGatewayUrl(url);
      if (!t) return;
      const cur = get().gatewayUrlHistory;
      if (cur[0] !== t) {
        const next = [t, ...cur.filter((u) => u !== t)].slice(0, GATEWAY_URL_HISTORY_MAX);
        try {
          localStorage.setItem(STORAGE_KEY_GATEWAY_URL_HISTORY, JSON.stringify(next));
        } catch { }
        set({ gatewayUrlHistory: next });
      }
      try { localStorage.setItem(STORAGE_KEY_LAST_GOOD_URL, t); } catch { }
      set({ lastGoodUrl: t });
    },

    resetConnectionSettings: async () => {
      for (const key of [
        STORAGE_KEY_GATEWAY_URL,
        STORAGE_KEY_GATEWAY_URL_HISTORY,
        STORAGE_KEY_LAST_GOOD_URL,
      ]) {
        try { localStorage.removeItem(key); } catch { }
      }
      set({
        gatewayUrl: DEFAULT_GATEWAY_URL,
        gatewayUrlHistory: [],
        lastGoodUrl: null,
        gatewayMode: deriveGatewayMode(DEFAULT_GATEWAY_URL),
      });
      await pushGatewayConfigToRust("local", DEFAULT_GATEWAY_URL);
      dropSessionAndReboot();
    },

    setAutoStartLocalNode: (autoStartLocalNode) => {
      try {
        localStorage.setItem(
          STORAGE_KEY_AUTO_START_LOCAL_NODE,
          autoStartLocalNode ? "true" : "false",
        );
      } catch { }
      set({ autoStartLocalNode });
    },
    setLogLevel: (logLevel) => {
      try { localStorage.setItem(STORAGE_KEY_LOG_LEVEL, logLevel); } catch { }
      set({ logLevel });
    },
    setLogFileSizeMb: (logFileSizeMb) => {
      try { localStorage.setItem(STORAGE_KEY_LOG_FILE_SIZE, String(logFileSizeMb)); } catch { }
      set({ logFileSizeMb });
    },
    setLogFileCount: (logFileCount) => {
      try { localStorage.setItem(STORAGE_KEY_LOG_FILE_COUNT, String(logFileCount)); } catch { }
      set({ logFileCount });
    },
    setFrontendLogLevel: (frontendLogLevel) => {
      try { localStorage.setItem(STORAGE_KEY_FRONTEND_LOG_LEVEL, frontendLogLevel); } catch { }
      setLoggerLevel(frontendLogLevel);
      set({ frontendLogLevel });
    },
  };
});

/**
 * Re-read the user-level preferences under the current account scope.
 * Machine-level connection settings (address / history / relay flag) are
 * deliberately left alone — the login round-trip itself depends on them.
 */
function rehydrateUserPrefs(): void {
  const theme = getPersistedTheme();
  const osTheme = readOsTheme();
  const fontSize = getPersistedFontSize();
  const contentWidth = getPersistedContentWidth();
  const opacity = getPersistedOpacity();
  const controlRadius = getPersistedControlRadius();
  const cardStyle = getPersistedCardStyle();
  const accentColor = getPersistedAccentColor();
  const customAccent = getPersistedAccentCustom();
  applyTheme(theme, osTheme);
  applyFontSize(fontSize);
  applyOpacity(opacity);
  applyControlRadius(controlRadius);
  applyCardStyle(cardStyle);
  applyContentWidth(contentWidth);
  applyAccentPreset(resolveAccentPreset(accentColor));
  pushAccentColorToRust(accentColor);
  useSettingsStore.setState({ theme, osTheme, fontSize, contentWidth, opacity, controlRadius, cardStyle, accentColor, customAccent });
}

onScopeChange(() => rehydrateUserPrefs());

/**
 * Hand the current accent color to the screenshot backend.
 *
 * The capture overlay runs in its own webview profile, so Rust is the only
 * place the hex survives between the main window and the overlay. Called from
 * `main.tsx` at boot — deliberately NOT at module scope, where the `invoke`
 * would fire during import (see the note in the store initializer).
 */
export function syncScreenshotAccent(): void {
  pushAccentColorToRust(useSettingsStore.getState().accentColor);
}
