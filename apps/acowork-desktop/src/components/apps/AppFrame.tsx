/**
 * Sandboxed host for an application's own front end (ADR-116 / ADR-121).
 *
 * The Desktop contributes only an iframe container and a narrow postMessage
 * bridge. The app owns its DOM, routing and bundle; the Gateway owns the
 * session ticket and the reverse proxy. The frame always loads through
 * `getGatewayUrl()`, so a Desktop pointed at a remote Gateway still opens
 * the app running on that machine.
 *
 * `allow-same-origin` is kept: an opaque origin makes `localStorage` and
 * IndexedDB throw, and a hosted app loses its preferences and its user fonts.
 * `allow-top-navigation` / `allow-modals` stay out — the app's own DOM is not
 * the Desktop's.
 *
 * Theme is re-pushed when the shell `light`/`dark` class changes, and the
 * interface language both travels in the entry URL (`?lang=`, the only channel
 * a boot-resolved app can see — see `bootLocale`) and is re-pushed with the
 * theme. Optional
 * `search` / `openFile` are the visual-preview channel (workspace file in
 * the editor pane) — they must not be used to attach MCP to the left-nav
 * user canvas.
 *
 * `openRequest` is the reverse: an app that cannot raise a file chooser of its
 * own asks the host, and the picked bytes come back down the ordinary
 * `openFile` channel. The host only advertises it (`caps`) because an app must
 * not hand its picker over to a shell that would never answer.
 */
import { useEffect, useMemo, useRef, useState } from "react";
import { getGatewayUrl } from "../../lib/config";
import { mintAppTicket, type AppDto } from "../../lib/apps-api";
import {
    getAppUiEntryUrl,
    getAppUiLatestVersion,
    hasAppUiVersion,
    hostVersion,
} from "../../lib/appUiCache";
import { galleryIconMap, readCachedGalleryIndex } from "../../lib/appGallery";
import { hostedAppIconSrc, hostedAppLetter } from "../../lib/hostedNavApps";
import { RemoteArtwork } from "../common/RemoteArtwork";
import { pickHostFile } from "../../lib/hostFilePicker";
import { openExternal } from "../../lib/openExternal";

interface BridgeMessage {
    channel?: string;
    type?: string;
    message?: string;
    id?: number | string;
    bridge?: number;
    name?: string;
    bytes?: Uint8Array;
    saveAs?: boolean;
    error?: string;
    /** Craft `*:dirty` — unsaved edits appeared or cleared. */
    dirty?: boolean;
    /** Publisher download / help link (`window.open` → host `shell.open`). */
    url?: string;
    /** `<input accept>` the app's own file chooser would have carried. */
    accept?: string;
}

/** Bridge features this host implements, announced to the app after boot. */
const HOST_FEATURES = ["openRequest"];

export interface AppFrameOpenFile {
    name: string;
    bytes: Uint8Array;
}

/** The visual-preview INPUT form: bytes sit behind a getter so React's dev
 *  performance track never walks a multi-MB Uint8Array index-by-index. A large
 *  PDF passed as a plain `bytes` prop made the pane freeze 20s+ in dev (the
 *  track deep-inspects props and `for..in`s a typed array = O(file size) per
 *  render); a getter is a function, which it stringifies instead. Caller keeps
 *  the array in a ref. */
export interface AppFrameOpenFileInput {
    name: string;
    getBytes: () => Uint8Array;
    /** Workspace-relative path for live subscribe (design doc 39). Falls back to `name`. */
    path?: string;
}

/** The app's Save: its bytes, plus whether the user picked the destination. */
export interface AppFrameSaveFile extends AppFrameOpenFile {
    saveAs: boolean;
}

/** How long an app may take to answer the host before the pane says so. */
const BOOT_TIMEOUT_MS = 25_000;
/** A delivery is answered (`opened` / `openFailed`); unacked, it is retried. */
const DELIVERY_RETRY_MS = 2_000;
const DELIVERY_TRIES = 3;

export function AppFrame({
    app,
    search,
    openFile,
    onSaveFile,
    onDirtyChange,
}: {
    app: AppDto;
    /** Extra query string (ticket stays in the fragment). */
    search?: string;
    /** Workspace file bytes for a visual preview iframe (behind a getter so a
     *  large file never lands in React props — see AppFrameOpenFileInput). */
    openFile?: AppFrameOpenFileInput | null;
    /** Write-back: the app's Save, landed in 我的文档. The resolved `name` is the
     *  entry's final name — the library may have de-duplicated it, and a Save As
     *  may have renamed it — so the app can retitle its own document. */
    onSaveFile?: (file: AppFrameSaveFile) => Promise<{ name?: string } | void>;
    /** Craft host `*:dirty` — left-nav uses this to guard quit/replace. */
    onDirtyChange?: (dirty: boolean) => void;
}) {
    const frameRef = useRef<HTMLIFrameElement>(null);
    const [src, setSrc] = useState<string | null>(null);
    const [error, setError] = useState<string | null>(null);
    const [notice, setNotice] = useState<string | null>(null);
    const [bootError, setBootError] = useState<string | null>(null);
    const [painted, setPainted] = useState(false);
    const [docInFlight, setDocInFlight] = useState(false);
    /** Bumped to reload the frame after a failed boot. */
    const [attempt, setAttempt] = useState(0);
    const pushThemeRef = useRef<() => void>(() => {});
    const lastThemeKeyRef = useRef<string | null>(null);
    const openFileRef = useRef(openFile);
    openFileRef.current = openFile;
    const onSaveFileRef = useRef(onSaveFile);
    onSaveFileRef.current = onSaveFile;
    const onDirtyChangeRef = useRef(onDirtyChange);
    onDirtyChangeRef.current = onDirtyChange;
    /** The app answered the host: it is up and can be handed a document. */
    const bootedRef = useRef(false);
    /** Bridge version the app announced (`hello` = 2; `ready` alone = 1). */
    const bridgeRef = useRef(0);
    /** What the app already took, so the same bytes do not re-open it. */
    const ackedRef = useRef<AppFrameOpenFileInput | null>(null);
    /** What the app asked us to save — it comes back as `openFile`. */
    const lastSavedRef = useRef<AppFrameOpenFile | null>(null);
    const deliveryRef = useRef<{
        id: number;
        timer: ReturnType<typeof setTimeout> | null;
    } | null>(null);
    const deliverySeq = useRef(0);
    /** A native open dialog is up: it answers once, so queue nothing else. */
    const pickingRef = useRef(false);

    useEffect(() => {
        let cancelled = false;
        setSrc(null);
        setError(null);
        setBootError(null);
        setPainted(false);
        setDocInFlight(false);
        bootedRef.current = false;
        bridgeRef.current = 0;
        ackedRef.current = null;
        deliveryRef.current = null;
        lastThemeKeyRef.current = null;
        // A frame that never says hello is a black rectangle: say so, and let
        // the user retry, instead of a loader that never ends.
        const watchdog = setTimeout(() => {
            if (cancelled || bootedRef.current) return;
            setBootError(`The app did not start. Its page never answered the host (bridge v2 expected).`);
        }, BOOT_TIMEOUT_MS);
        (async () => {
            try {
                const ticket = await mintAppTicket(app.id);
                if (cancelled) return;
                const extra = withControlParam(search, bootLocale()); // `?control=1&lang=…`
                // ADR-127: prefer the local ui/ cache (same complete .app, ui/ only,
                // with hosted-bridge woven into index.html — the zip entry has none).
                // Fall back to the Gateway channel so a machine that has not run
                // ui_install yet still opens (and benefits from streaming/brotli).
                const version = hostVersion(app);
                let entry: string | null = null;
                // Prefer the Gateway's current installed_version; on `ui_stale`
                // keep the newest bridged local tree usable (ADR-127 §3.2).
                if (version && (await hasAppUiVersion(app.id, version))) {
                    entry = await getAppUiEntryUrl(app.id, version);
                } else {
                    const latest = await getAppUiLatestVersion(app.id);
                    if (latest) entry = await getAppUiEntryUrl(app.id, latest);
                }
                let page: string;
                if (entry) {
                    page = mergeQuery(entry, extra);
                } else {
                    const gatewayBase = `${getGatewayUrl()}/api/apps/${encodeURIComponent(app.id)}${app.ui_path}`;
                    // Version-key the Gateway entry URL: a heuristic-cached index from an
                    // older install keeps requesting superseded hashed assets.
                    page = mergeQuery(gatewayBase, `${extra}&v=${entryCacheKey(app)}`);
                }
                setSrc(`${page}#ticket=${encodeURIComponent(ticket)}`);
            } catch (e) {
                if (!cancelled) setError(e instanceof Error ? e.message : String(e));
            }
        })();
        return () => {
            cancelled = true;
            clearTimeout(watchdog);
        };
    }, [app.id, app.ui_path, app.installed_version, app.version, app.installed_at, search, attempt]);

    const post = (message: Record<string, unknown>) => {
        frameRef.current?.contentWindow?.postMessage({ channel: "acowork", ...message }, "*");
    };

    const pushTheme = () => {
        const win = frameRef.current?.contentWindow;
        if (!win) return;
        const root = document.documentElement;
        const accent =
            getComputedStyle(root).getPropertyValue("--color-accent").trim() || "#3b82f6";
        // settingsStore only toggles `.dark` on <html>; there is no `.light`.
        const theme = root.classList.contains("dark") ? "dark" : "light";
        // The locale a hosted app must render in — the shell's interface
        // language, for the reason given on {@link bootLocale}.
        const locale = bootLocale();
        const key = `${theme}|${accent}|${locale}`;
        if (lastThemeKeyRef.current === key) return;
        lastThemeKeyRef.current = key;
        win.postMessage({ channel: "acowork", type: "theme", theme, accent, locale }, "*");
        win.postMessage({ channel: "acowork", type: "locale", locale }, "*");
    };
    pushThemeRef.current = pushTheme;

    /** Stop retrying: the app took the document, or it refused it. */
    const settleDelivery = () => {
        const delivery = deliveryRef.current;
        if (delivery?.timer) clearTimeout(delivery.timer);
        deliveryRef.current = null;
    };

    /**
     * A hand-over is not fire-and-forget: the app answers `opened`, so an
     * unacked delivery is the same document sent again under the same id —
     * never a reopen of one that worked, and never a loader left hanging.
     */
    const armDelivery = (id: number, tries: number) => {
        const timer = setTimeout(() => {
            if (deliveryRef.current?.id !== id) return;
            const payload = openFileRef.current;
            if (!payload || tries >= DELIVERY_TRIES - 1) {
                settleDelivery();
                setDocInFlight(false);
                setNotice(`The app did not take ${payload?.name ?? "the document"}. Reopen it to try again.`);
                return;
            }
            post({
                type: "openFile",
                name: payload.name,
                path: payload.path ?? payload.name,
                bytes: payload.getBytes(),
                id,
            });
            armDelivery(id, tries + 1);
        }, DELIVERY_RETRY_MS);
        deliveryRef.current = { id, timer };
    };

    const pushOpenFile = () => {
        const payload = openFileRef.current;
        // Nothing goes into a frame that has not answered: an app that is not
        // drawn yet (or not listening) would drop the document on the floor.
        if (!frameRef.current?.contentWindow || !payload) return;
        if (!bootedRef.current) return;
        if (sameBytes(payload, lastSavedRef.current)) return; // it just wrote these
        if (sameBytes(payload, ackedRef.current)) return; // already in, and it drew them
        if (deliveryRef.current) return; // one document in flight at a time
        const id = ++deliverySeq.current;
        deliveryRef.current = { id, timer: null };
        post({
            type: "openFile",
            name: payload.name,
            path: payload.path ?? payload.name,
            bytes: payload.getBytes(),
            id,
        });
        // Cover the iframe only for the first hand-off. Follow-up openFile
        // (MCP autosave / disk echo) refreshes the canvas in place — hiding
        // behind "Opening …" again looks like a full app reload.
        if (!ackedRef.current) {
            setDocInFlight(true);
        }
        // A v1 package answers nothing: one hand-over and no verdict.
        if (bridgeRef.current >= 2) armDelivery(id, 0);
    };

    /**
     * Open a file on the app's behalf.
     *
     * WKWebView only honours a file chooser raised while the window still holds
     * its user activation, and an egui/wasm app raises one from a later
     * animation frame — so its click is dropped and no panel ever appears.
     * WebView2 is lenient, which is why the same package behaves per platform.
     * The host asks the OS instead: a native dialog needs no activation. The
     * result travels back down as an ordinary `openFile` under the id the app
     * asked with, so it cannot be confused with a workspace hand-over.
     *
     * The path is never the app's to choose — it comes from the dialog the user
     * answered, which is what makes reading it safe.
     */
    const requestHostOpen = async (id?: number | string, accept?: string) => {
        // One OS dialog at a time is the platform's limit, not a preference. A
        // request that cannot be served is still answered: the app holds its own
        // picker open until something closes it, and silence makes it wait.
        if (pickingRef.current) {
            post({ type: "openCancelled", id });
            return;
        }
        pickingRef.current = true;
        try {
            const picked = await pickHostFile({ accept });
            if (!picked) {
                post({ type: "openCancelled", id });
                return;
            }
            post({ type: "openFile", id, name: picked.name, bytes: picked.bytes });
        } catch (e) {
            // A failed read is still an answer: leave the app waiting and its own
            // timeout decides what the user sees. The reason is the host's.
            post({ type: "openCancelled", id });
            setNotice(e instanceof Error ? e.message : String(e));
        } finally {
            pickingRef.current = false;
        }
    };

    useEffect(() => {
        const onMessage = (event: MessageEvent<BridgeMessage>) => {
            const data = event.data;
            if (!data || data.channel !== "acowork") return;
            // Only accept messages from the iframe we own. With an opaque
            // origin `event.origin` is "null", so source identity is the check.
            if (event.source !== frameRef.current?.contentWindow) return;
            if (data.type === "hello" || data.type === "ready") {
                // `hello` carries the bridge version; `ready` is what a package
                // built before that contract still sends.
                bridgeRef.current = typeof data.bridge === "number" ? data.bridge : 1;
                bootedRef.current = true;
                setBootError(null);
                pushTheme();
                // What this shell can do for the app beyond the base contract.
                post({ type: "caps", features: HOST_FEATURES });
                setPainted(true);
                pushOpenFile();
            }
            if (data.type === "openRequest") {
                void requestHostOpen(data.id, data.accept);
            }
            if (data.type === "opened") {
                if (deliveryRef.current?.id === data.id) {
                    settleDelivery();
                    ackedRef.current = openFileRef.current ?? null;
                    setNotice(null);
                    // The ack says the app took the bytes, not that it has
                    // painted them: uncovering on the ack itself shows its start
                    // screen for a frame or two.
                    requestAnimationFrame(() => requestAnimationFrame(() => setDocInFlight(false)));
                }
            }
            if (data.type === "openFailed") {
                if (deliveryRef.current?.id === data.id) {
                    settleDelivery();
                    setDocInFlight(false);
                    setNotice(String(data.error ?? "the app refused the document"));
                }
            }
            if (data.type === "error") {
                // The app's own exception. It goes to the Desktop log so a
                // user's report has evidence behind it.
                const raw = String(data.message ?? "");
                console.error(`[app ${app.id}] ${raw}`);
                // Wasm aborts surface as this JS message; say what the user can do.
                const friendly = /RuntimeError:\s*unreachable/i.test(raw)
                    ? "The document could not be opened (the viewer hit an internal error). Try another file, or open a smaller PDF first and retry."
                    : raw;
                setNotice(friendly);
            }
            if (data.type === "notify") setNotice(String(data.message ?? ""));
            if (data.type === "openUrl") {
                const url = String(data.url ?? "");
                // http(s) downloads/help; mailto: from Craft doc/prototype links.
                if (/^(https?:|mailto:)/i.test(url)) {
                    void openExternal(url).catch((e) => {
                        console.error(`[app ${app.id}] openUrl failed:`, e);
                    });
                }
            }
            if (data.type === "dirty") {
                onDirtyChangeRef.current?.(Boolean(data.dirty));
            }
            if (data.type === "saveFile") {
                const save = onSaveFileRef.current;
                const id = data.id;
                const reply = (type: string, extra: Record<string, unknown> = {}) => {
                    post({ type, ...(id === undefined ? {} : { id }), ...extra });
                };
                if (!save || !data.bytes) {
                    reply("saveFailed", { error: "no workspace file to save into" });
                    return;
                }
                const name = String(data.name || "document");
                // Guests may hand save bytes over as a transferred ArrayBuffer; the write
                // path needs a Uint8Array (an ArrayBuffer has no `.length`).
                const bytes = data.bytes instanceof Uint8Array ? data.bytes : new Uint8Array(data.bytes);
                lastSavedRef.current = { name, bytes };
                void save({ name, bytes, saveAs: Boolean(data.saveAs) }).then(
                    (done) => reply("saved", done?.name ? { name: done.name } : {}),
                    (e) => reply("saveFailed", { error: e instanceof Error ? e.message : String(e) }),
                );
            }
        };
        window.addEventListener("message", onMessage);
        return () => window.removeEventListener("message", onMessage);
    }, [app.id]);

    useEffect(() => {
        const observer = new MutationObserver(() => pushThemeRef.current());
        observer.observe(document.documentElement, {
            attributes: true,
            attributeFilter: ["class", "lang"],
        });
        return () => observer.disconnect();
    }, []);

    useEffect(() => {
        pushOpenFile();
    }, [openFile, src]);

    const galleryIcons = useMemo(
        () => galleryIconMap(readCachedGalleryIndex()),
        [app.id, app.icon, app.nav_icon],
    );
    const iconSrc = hostedAppIconSrc(app, galleryIcons);
    const letter = hostedAppLetter(app);
    const splashLabel = docInFlight
        ? `Opening ${openFile?.name ?? "document"}…`
        : `Opening ${app.name}…`;

    if (error) {
        return (
            <div className="flex h-full flex-col items-center justify-center gap-2 p-6 text-xs text-text-tertiary">
                <span>Failed to open {app.name}</span>
                <span className="text-text-tertiary/80">{error}</span>
            </div>
        );
    }
    if (!src) {
        return (
            <AppSplash
                iconSrc={iconSrc}
                letter={letter}
                label={splashLabel}
            />
        );
    }

    return (
        <div className="relative flex h-full min-h-0 flex-col">
            <div className="relative min-h-0 flex-1">
                <iframe
                    ref={frameRef}
                    src={src}
                    title={app.name}
                    sandbox="allow-scripts allow-same-origin allow-forms allow-popups allow-downloads"
                    onLoad={() => {
                        pushTheme();
                        pushOpenFile();
                    }}
                    className="h-full w-full border-0 bg-page-bg"
                />
                {(!painted || docInFlight) && (
                    <div className="absolute inset-0 bg-page-bg">
                        {bootError ? (
                            <div className="flex h-full flex-col items-center justify-center gap-2 px-6 text-center text-xs text-text-tertiary">
                                <span>{bootError}</span>
                                <button
                                    type="button"
                                    onClick={() => setAttempt((n) => n + 1)}
                                    className="rounded-md btn-solid px-2 py-1"
                                >
                                    Try again
                                </button>
                            </div>
                        ) : (
                            <AppSplash
                                iconSrc={iconSrc}
                                letter={letter}
                                label={splashLabel}
                            />
                        )}
                    </div>
                )}
                {/* Overlay — never shrink the iframe. A layout notice reflows the
                    hosted canvas (egui) and the page looks stretched / wrong-ratio. */}
                {notice && (
                    <div className="absolute inset-x-0 top-0 z-10 border-b border-border-divider bg-page-bg/95 px-3 py-1.5 text-xs text-text-secondary backdrop-blur-sm">
                        {notice}
                        <button type="button" onClick={() => setNotice(null)} className="ml-2 text-text-tertiary">
                            dismiss
                        </button>
                    </div>
                )}
            </div>
        </div>
    );
}

/** Centered app glyph + sweeping light bar — sole boot splash (package Loading is stripped). */
function AppSplash({
    iconSrc,
    letter,
    label,
}: {
    iconSrc: string | null;
    letter: string;
    label: string;
}) {
    const tile = (
        <div
            aria-hidden
            className="flex h-16 w-16 items-center justify-center rounded-2xl bg-surface-hover text-2xl font-semibold text-text-secondary"
        >
            {letter}
        </div>
    );
    return (
        <div
            role="status"
            aria-live="polite"
            className="flex h-full flex-col items-center justify-center gap-5"
        >
            {iconSrc ? (
                <RemoteArtwork
                    src={iconSrc}
                    className="h-16 w-16 rounded-2xl object-cover shadow-sm"
                    fallback={tile}
                />
            ) : (
                tile
            )}
            <div className="app-splash-track" aria-hidden>
                <div className="app-splash-bar" />
            </div>
            <span className="sr-only">{label}</span>
        </div>
    );
}

function sameBytes(
    a: AppFrameOpenFileInput | AppFrameOpenFile | null,
    b: AppFrameOpenFileInput | AppFrameOpenFile | null,
): boolean {
    if (!a || !b) return false;
    if (a.name !== b.name) return false;
    const ab = "getBytes" in a ? a.getBytes() : a.bytes;
    const bb = "getBytes" in b ? b.getBytes() : b.bytes;
    if (ab.length !== bb.length) return false;
    for (let i = 0; i < ab.length; i += 1) if (ab[i] !== bb[i]) return false;
    return true;
}

/**
 * The entry URL's cache key: the installed version plus the install stamp.
 *
 * A hosted app's entry page is not the packaged file — the app weaves its own
 * bridge script in at serve time — and an answer with only `Last-Modified` is
 * heuristically fresh for a while, so the WebView replays the copy it has and
 * never sees the new bridge. Keying on the version alone fails exactly once:
 * reinstalling the same version (a test package, a hot fix) leaves the URL
 * byte-identical and the stale page in charge. The install stamp moves on every
 * install, which is the signal the version cannot carry.
 */
function entryCacheKey(app: AppDto): string {
    const version = app.installed_version ?? app.version;
    // RFC 3339 or a bare unix second — keep the alphanumerics, drop `:`/`+`/`T`.
    const stamp = (app.installed_at ?? "").replace(/[^0-9a-z]/gi, "");
    return encodeURIComponent(stamp ? `${version}-${stamp}` : version);
}

function normalizeSearch(search?: string): string {
    if (!search) return "";
    const trimmed = search.trim();
    if (!trimmed) return "";
    return trimmed.startsWith("?") ? trimmed : `?${trimmed}`;
}

/** Append `?a=1` / `&a=1` style params onto a base URL that may already have a query. */
function mergeQuery(base: string, query: string): string {
    const q = query.trim();
    if (!q || q === "?") return base;
    const params = q.startsWith("?") || q.startsWith("&") ? q.slice(1) : q;
    if (!params) return base;
    return base.includes("?") ? `${base}&${params}` : `${base}?${params}`;
}

/** FigCraft's `window.figcraft` control API is opt-in via `?control`. The
 *  interface language travels as `?lang=` because an app that resolves its
 *  language at boot cannot be told later — see {@link bootLocale}. */
function withControlParam(search: string | undefined, locale: string): string {
    const extra = normalizeSearch(search);
    const params = new URLSearchParams(extra.startsWith("?") ? extra.slice(1) : extra);
    if (!params.has("control")) params.set("control", "1");
    if (!params.has("lang")) params.set("lang", locale);
    return `?${params.toString()}`;
}

/**
 * The language a hosted app must start in: the shell's interface language.
 *
 * The bridge's `locale` message arrives after boot, but a wasm app picks its
 * language once, before its first frame, and freezes it — VectorCraft's web
 * shell seeds `i18n::set_system_locales` from `?lang=` first and the browser's
 * `navigator.languages` after it, and that call keeps the first answer it gets
 * (`apps/vectorcraft-web/src/web.rs`, `crates/ui-egui/src/i18n.rs`). So the only
 * channel that reaches such an app's first frame is the entry URL; without it
 * the app renders in the OS language no matter what ACowork is set to.
 *
 * Read per entry, never as an effect dependency: changing the interface
 * language re-pushes the bridge, it must not reload the app.
 */
function bootLocale(): string {
    return document.documentElement.lang || navigator.language || "en";
}