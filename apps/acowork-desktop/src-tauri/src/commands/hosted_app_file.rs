//! Read the bytes of a file the HOST picked in a native dialog.
//!
//! This is the read half of the hosted-app `openRequest` hand-over (ADR-116
//! bridge). A hosted app cannot always raise its own file chooser: WKWebView
//! only honours one raised inside the window's current user activation, and an
//! egui/wasm app raises it from a later animation frame, so the click is
//! dropped and no panel ever appears. WebView2 is lenient, which is why the
//! same package only misbehaves on macOS. The host can ask the OS instead —
//! `dialog:allow-open` is already a capability of the main webview — and hand
//! the bytes back down the bridge as an ordinary `openFile`.
//!
//! Security shape: the path comes from the dialog result held by the host's
//! own JS, never from a frame. The user already named this exact file by
//! choosing it, so the command widens nothing; a frame has no way to reach it
//! with a path of its own (frames get no IPC surface — see the capability
//! file, which scopes by `webviews`, not `windows`).

use std::io::Read;

/// Largest document the bridge will carry into a frame.
///
/// A hosted app's document is a design file, not a video: FigCraft's own
/// saved files are tens of KB. The ceiling exists so a pathological pick
/// cannot turn the webview's IPC buffer into an out-of-memory report — the
/// alternative (silent truncation) would hand the app a corrupt document.
const MAX_HOST_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// A path `std::fs` can open for every case the dialog can hand back.
///
/// On Windows the dialog returns a plain `C:\dir\file` path, and `CreateFileW`
/// fails past `MAX_PATH` unless the extended-length prefix is already on the
/// string — reachable with one deep Desktop/OneDrive path. The prefix disables
/// parser normalisation, which is safe here precisely because a dialog result
/// is already absolute and normalised.
fn openable_path(raw: &str) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        if raw.starts_with(r"\\?\") {
            return std::path::PathBuf::from(raw);
        }
        if let Some(unc) = raw.strip_prefix(r"\\") {
            return std::path::PathBuf::from(format!(r"\\?\UNC\{unc}"));
        }
        return std::path::PathBuf::from(format!(r"\\?\{raw}"));
    }
    #[cfg(not(windows))]
    {
        std::path::PathBuf::from(raw)
    }
}

/// Read a picked file with the bridge's size ceiling applied.
///
/// Split out from the command so the ceiling and the path handling are
/// testable without an IPC round trip (`tauri::ipc::Response` only surfaces
/// its payload through an internal body type).
fn read_capped(raw: &str) -> Result<Vec<u8>, String> {
    read_capped_by(raw, MAX_HOST_FILE_BYTES)
}

/// The ceiling applied to the bytes actually read, not to the size
/// `metadata` reports. A dialog can name a FIFO, a character device or a
/// special file whose reported length is zero (or a page size) while it
/// streams without end, and a limit that only gates on the reported length
/// is no limit at all: it waves the read through and then buffers forever.
fn read_capped_by(raw: &str, limit: u64) -> Result<Vec<u8>, String> {
    let path = openable_path(raw);
    // The file the user just named, never a path a frame supplied — so the
    // reason says what happened to them, without repeating a whole home
    // directory into the host's notice banner.
    let named = std::path::Path::new(raw)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| raw.to_string());
    let file = std::fs::File::open(&path).map_err(|e| format!("Failed to read '{named}': {e}"))?;
    // One byte past the limit answers "at the ceiling" and "over it"
    // differently, and never allocates the file the bridge is refusing.
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed to read '{named}': {e}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!(
            "'{named}' is larger than the app bridge's {} MB limit",
            (limit / (1024 * 1024)).max(1)
        ));
    }
    Ok(bytes)
}

/// Return the picked file's bytes as a raw IPC payload.
///
/// `tauri::ipc::Response` ships the buffer as an `ArrayBuffer` instead of
/// letting serde turn `Vec<u8>` into an array of numbers: a 27 KB document
/// becomes ~160 KB of JSON text that the webview then has to parse back.
#[tauri::command]
pub async fn read_host_file_bytes(file_path: String) -> Result<tauri::ipc::Response, String> {
    Ok(tauri::ipc::Response::new(read_capped(&file_path)?))
}

#[cfg(test)]
mod tests {
    use super::{openable_path, read_capped, read_capped_by};

    /// The picked file survives the read intact.
    #[test]
    fn reads_a_file_the_dialog_handed_back() {
        let dir = std::env::temp_dir().join(format!("acowork_host_file_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Mobileapp.figcraft");
        std::fs::write(&file, b"PK\x03\x04 design").unwrap();

        let bytes = read_capped(&file.display().to_string()).expect("a picked file is readable");
        assert_eq!(&bytes[..], b"PK\x03\x04 design");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// A missing path is an error, never an empty document: the app would
    /// otherwise open a blank board and the user would read it as success.
    #[test]
    fn refuses_a_path_that_is_not_there() {
        let missing = std::env::temp_dir().join("acowork-definitely-not-here.figcraft");
        let err = read_capped(&missing.display().to_string()).expect_err("missing files must fail");
        assert!(err.contains("Failed to read"), "unexpected error: {err}");
    }

    /// The ceiling holds on what a path yields, not on what it claims: a file
    /// of bytes with no end passes every length check and would otherwise be
    /// buffered until the process is killed.
    #[cfg(unix)]
    #[test]
    fn an_endless_stream_stops_at_the_limit() {
        let err = read_capped_by("/dev/zero", 4096).expect_err("an endless read must fail");
        assert!(err.contains("larger than"), "unexpected error: {err}");
    }

    /// The reason is said without the absolute path: it reaches the host's
    /// notice banner, where a whole home directory is noise at best.
    #[test]
    fn a_refused_file_is_named_without_its_directory() {
        let dir = std::env::temp_dir().join(format!("acowork_host_file_cap_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("big.figcraft");
        std::fs::write(&file, [7u8; 64]).unwrap();

        let err = read_capped_by(&file.display().to_string(), 8).expect_err("over the limit");
        assert!(err.contains("big.figcraft"), "unexpected error: {err}");
        assert!(!err.contains(&dir.display().to_string()), "leaked the path: {err}");

        // At or under the limit the bytes arrive whole.
        assert_eq!(read_capped_by(&file.display().to_string(), 64).unwrap().len(), 64);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(windows)]
    #[test]
    fn windows_paths_get_the_extended_length_prefix() {
        assert_eq!(
            openable_path(r"C:\Users\me\Desktop\Mobileapp.figcraft"),
            std::path::PathBuf::from(r"\\?\C:\Users\me\Desktop\Mobileapp.figcraft")
        );
        // Already prefixed: left alone (double prefixing breaks it).
        assert_eq!(
            openable_path(r"\\?\C:\x.fig"),
            std::path::PathBuf::from(r"\\?\C:\x.fig")
        );
        // UNC: \\server\share becomes \\?\UNC\server\share.
        assert_eq!(
            openable_path(r"\\server\share\x.fig"),
            std::path::PathBuf::from(r"\\?\UNC\server\share\x.fig")
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_paths_pass_through_untouched() {
        assert_eq!(
            openable_path("/Users/me/Mobileapp.figcraft"),
            std::path::PathBuf::from("/Users/me/Mobileapp.figcraft")
        );
    }
}
