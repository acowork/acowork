/**
 * Ask the operating system for a file on behalf of a hosted app (ADR-116).
 *
 * A hosted app cannot always raise its own picker. WKWebView only honours a
 * file chooser raised while the window still holds its user activation, and an
 * egui/wasm app raises one from a later animation frame — the click is dropped
 * and no panel appears. WebView2 is lenient, which is why the same package
 * behaves differently per platform. The host can ask the OS instead: the
 * dialog runs natively, so it needs no user activation at all.
 *
 * The bytes then travel back down the bridge as an ordinary `openFile`, and
 * the app hands itself the file through the input it already knows how to
 * read. Nothing in this module is FigCraft-specific: any app that opens files
 * through `<input type="file">` is served by it.
 *
 * Single-file by contract. The bridge's `openFile` carries one name and one
 * buffer, which is what these apps pick; widening it is a bridge change, not a
 * parameter here.
 */
import { invoke } from "@tauri-apps/api/core";
import type { DialogFilter } from "@tauri-apps/plugin-dialog";

export interface PickedHostFile {
    /** Basename only: the app never learns where the file lives on disk. */
    name: string;
    bytes: Uint8Array;
}

/** `<input accept>` → the native dialog's filters.
 *
 * `accept` is a comma list mixing extensions (`.figcraft`) with MIME globs
 * (`image/*`), and a native filter can only express extensions. The globs are
 * dropped rather than guessed at: a filter that omits a format the app would
 * have hidden is a working picker, an invented mapping silently hides files
 * the app accepts. With nothing mappable the dialog offers every file, exactly
 * as a browser does for `accept="image/*"`.
 */
export function dialogFiltersFromAccept(accept?: string, label = "Files"): DialogFilter[] | undefined {
    const extensions = (accept ?? "")
        .split(",")
        .map((entry) => entry.trim().replace(/^\./, "").toLowerCase())
        .filter((entry) => /^[a-z0-9]+$/.test(entry));
    const unique = Array.from(new Set(extensions));
    return unique.length ? [{ name: label, extensions: unique }] : undefined;
}

/** Last segment of a host path, under either separator.
 *
 * The dialog answers `C:\Users\me\Desktop\Mobileapp.figcraft` on Windows and
 * `/Users/me/Mobileapp.figcraft` elsewhere. Splitting on `/` alone would hand
 * the app a whole path as its document name.
 */
export function hostPathBaseName(path: string): string {
    const segments = path.replace(/\\/g, "/").split("/").filter(Boolean);
    return segments[segments.length - 1] ?? "";
}

/**
 * Show the native open dialog and read what the user chose.
 *
 * `null` means the user cancelled — a different outcome from a failure, and
 * the caller must not report one.
 */
export async function pickHostFile(opts?: { accept?: string; label?: string }): Promise<PickedHostFile | null> {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const filters = dialogFiltersFromAccept(opts?.accept, opts?.label);
    const picked = await open({ multiple: false, ...(filters ? { filters } : {}) });
    if (typeof picked !== "string" || !picked) return null;
    const buffer = await invoke<ArrayBuffer | Uint8Array>("read_host_file_bytes", { filePath: picked });
    return {
        name: hostPathBaseName(picked),
        bytes: buffer instanceof Uint8Array ? buffer : new Uint8Array(buffer),
    };
}
