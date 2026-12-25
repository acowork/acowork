//! Client-side hosted-app UI cache (ADR-127).
//!
//! Host install lands the service on the Gateway; this module caches the same
//! complete `.app` on the Desktop machine and keeps only the `ui/` subtree.
//! Cache key: `{home}/.acowork/app-ui/{app_id}/{installed_version}/`.
//!
//! The packaged `ui/index.html` has **no** postMessage bridge — Craft apps
//! weave `dev/craft-bridge/hosted-bridge.js` at serve time. A local iframe
//! therefore MUST receive the same weave after extract, or `AppFrame` gets a
//! black rectangle that never answers `hello`.
//!
//! Hide (`disabled` → local `hidden`) is persisted next to the cache so it
//! never reaches the Gateway.

/// Compile-time copy of the Craft bridge template (single source of truth).
const BRIDGE_TEMPLATE: &str =
    include_str!("../../../../../dev/craft-bridge/hosted-bridge.js");

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::AppHandle;

const CACHE_ROOT_NAME: &str = "app-ui";
const HIDDEN_FILE: &str = "hidden.json";
const MAX_PACKAGE_BYTES: u64 = 200 * 1024 * 1024;

/// Loopback port that serves `{cache_root}/…` so relative wasm/js URLs resolve.
/// `convertFileSrc` / asset protocol drops the directory for `./foo.js` and
/// 404s the Craft bundle (see desktop log `File does not exist at path: *.wasm`).
static UI_STATIC_PORT: OnceLock<u16> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUiStatus {
    pub app_id: String,
    pub versions: Vec<String>,
    pub hidden: bool,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUiCacheReport {
    pub bytes: u64,
    pub apps: Vec<AppUiStatus>,
}

fn home_acowork() -> Result<PathBuf, String> {
    let home = dirs_next_home().ok_or_else(|| "cannot resolve user home directory".to_string())?;
    Ok(home.join(".acowork"))
}

/// Prefer the same home resolution the rest of Desktop uses (`HOME` /
/// `USERPROFILE`). Avoid pulling a new crate just for this.
fn dirs_next_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn cache_root() -> Result<PathBuf, String> {
    let root = home_acowork()?.join(CACHE_ROOT_NAME);
    fs::create_dir_all(&root).map_err(|e| format!("create app-ui cache root: {e}"))?;
    Ok(root)
}

fn app_dir(app_id: &str) -> Result<PathBuf, String> {
    validate_segment(app_id, "app_id")?;
    Ok(cache_root()?.join(app_id))
}

fn version_dir(app_id: &str, version: &str) -> Result<PathBuf, String> {
    validate_segment(version, "version")?;
    Ok(app_dir(app_id)?.join(version))
}

fn validate_segment(raw: &str, label: &str) -> Result<(), String> {
    let s = raw.trim();
    if s.is_empty()
        || s.contains('/')
        || s.contains('\\')
        || s.contains("..")
        || s.chars().any(|c| c.is_control())
    {
        return Err(format!("invalid {label}"));
    }
    Ok(())
}

fn hidden_path() -> Result<PathBuf, String> {
    Ok(cache_root()?.join(HIDDEN_FILE))
}

fn read_hidden() -> BTreeSet<String> {
    let Ok(path) = hidden_path() else {
        return BTreeSet::new();
    };
    let Ok(bytes) = fs::read(&path) else {
        return BTreeSet::new();
    };
    serde_json::from_slice::<BTreeSet<String>>(&bytes).unwrap_or_default()
}

fn write_hidden(set: &BTreeSet<String>) -> Result<(), String> {
    let path = hidden_path()?;
    let bytes = serde_json::to_vec_pretty(set).map_err(|e| e.to_string())?;
    atomic_write(&path, &bytes)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    {
        let mut f = File::create(&tmp).map_err(|e| format!("write temp: {e}"))?;
        f.write_all(bytes).map_err(|e| format!("write temp: {e}"))?;
        f.sync_all().ok();
    }
    fs::rename(&tmp, path).map_err(|e| format!("commit write: {e}"))
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            total = total.saturating_add(dir_size(&p));
        } else if let Ok(meta) = entry.metadata() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

/// Bridged version dirs only — an unwoven extract must not count as ready
/// (ADR-127 §3.3).
fn list_versions(app_id: &str) -> Vec<String> {
    let Ok(dir) = app_dir(app_id) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut versions: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_dir() && index_is_bridged(&e.path()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    versions.sort();
    versions
}

/// Resolve a zip-relative path under `staging`, refusing absolute / drive /
/// parent components (Windows zip-slip via `ui/C:/…` etc.).
fn safe_join_under(staging: &Path, rel: &str) -> Result<PathBuf, String> {
    use std::path::{Component, Path as StdPath};
    let path = StdPath::new(rel);
    if path.is_absolute() {
        return Err(format!("zip-slip entry refused (absolute): {rel}"));
    }
    let mut norm = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Normal(s) => norm.push(s),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("zip-slip entry refused: {rel}"));
            }
        }
    }
    if norm.as_os_str().is_empty() {
        return Err(format!("zip-slip entry refused (empty): {rel}"));
    }
    let out = staging.join(&norm);
    // Windows: `Path::join` with an absolute second arg replaces the base.
    if !out.starts_with(staging) {
        return Err(format!("zip-slip entry refused (escapes staging): {rel}"));
    }
    Ok(out)
}

fn verify_sha256(bytes: &[u8], expected_hex: &str) -> Result<(), String> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("malformed package sha256".into());
    }
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let got = format!("{:x}", hasher.finalize());
    if got != expected {
        return Err(format!("package sha256 mismatch (got {got})"));
    }
    Ok(())
}

/// Extract only `ui/**` from a complete `.app` zip into `dest` (the version dir),
/// then weave the hosted-bridge into `index.html` so a local iframe can talk.
///
/// `fonts_base` is `{gateway}/api/apps/{id}` — local origin has no `/ui/` path
/// segment, so the bridge's relative `/fonts` resolver would miss the Gateway
/// fonts channel without an absolute base.
fn extract_ui_only(
    app_id: &str,
    package: &[u8],
    dest: &Path,
    fonts_base: &str,
) -> Result<(), String> {
    if dest.exists() {
        fs::remove_dir_all(dest).map_err(|e| format!("clear version dir: {e}"))?;
    }
    let staging = dest.with_extension("staging");
    if staging.exists() {
        fs::remove_dir_all(&staging).ok();
    }
    fs::create_dir_all(&staging).map_err(|e| format!("create staging: {e}"))?;

    let cursor = std::io::Cursor::new(package);
    let mut archive =
        zip::ZipArchive::new(cursor).map_err(|e| format!("open .app zip: {e}"))?;
    let mut wrote_any = false;
    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|e| format!("read zip entry: {e}"))?;
        let name = file.name().replace('\\', "/");
        let rel = match name.strip_prefix("ui/") {
            Some(r) => r,
            None if name == "ui" => continue,
            None => continue,
        };
        if rel.is_empty() {
            continue;
        }
        let out = safe_join_under(&staging, rel)?;
        if file.is_dir() {
            fs::create_dir_all(&out).map_err(|e| format!("mkdir: {e}"))?;
        } else {
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("mkdir parent: {e}"))?;
            }
            let mut buf = Vec::new();
            file.read_to_end(&mut buf)
                .map_err(|e| format!("read entry bytes: {e}"))?;
            fs::write(&out, &buf).map_err(|e| format!("write entry: {e}"))?;
            wrote_any = true;
        }
    }
    if !wrote_any {
        let _ = fs::remove_dir_all(&staging);
        return Err("package contains no ui/ subtree".into());
    }
    let index = staging.join("index.html");
    if !index.is_file() {
        let _ = fs::remove_dir_all(&staging);
        return Err("package ui/ has no index.html".into());
    }
    weave_bridge(app_id, &index, fonts_base)?;
    fs::rename(&staging, dest).map_err(|e| format!("commit ui cache: {e}"))?;
    Ok(())
}

/// Stock `fontUrl` body from `hosted-bridge.js` — replaced when weaving a
/// local-origin cache so fonts still hit the Gateway channel. Keep this
/// byte-identical to the template (leading indent included).
const STOCK_FONT_URL: &str = concat!(
    "  function fontUrl(family){\n",
    "    var at=(location.pathname||\"\").indexOf(\"/ui/\");\n",
    "    var base=at>=0?(location.pathname||\"\").slice(0,at):\"\";\n",
    "    return base+\"/fonts/\"+encodeURIComponent(family);\n",
    "  }"
);

/// Per-app `themeCommand(dark){…}` bodies — must match `<app>-acowork/src/ui.rs`
/// (same slots `apply-bridge.py` preserves). Local cache used to weave
/// `return null;` for every app, so egui never got `view.dark` / `ui.theme`.
fn bridge_theme_slot(app_id: &str) -> &'static str {
    match app_id {
        "deckcraft" => "return [\"view.dark\",{on:dark}];",
        "wordcraft" => "return [\"ui.theme\",{value:dark?\"dark\":\"light\"}];",
        "gridcraft" => "return [\"view.darkMode\",{on:dark}];",
        "pdfcraft" => "return [\"view.theme.\"+(dark?\"dark\":\"light\"),{}];",
        "figcraft" => {
            "if(document.body)document.body.style.background=dark?\"#2c2c2c\":\"#f5f5f5\";\n    return [dark?\"view.themeDark\":\"view.themeLight\",{}];"
        }
        // VectorCraft follows CSS colorScheme only (no page API theme command).
        _ => "return null;",
    }
}

/// Per-app `langCommand(tag){…}` bodies — same source as [`bridge_theme_slot`].
fn bridge_lang_slot(app_id: &str) -> &'static str {
    match app_id {
        "wordcraft" | "pdfcraft" => {
            "var L={\"en\":\"en\",\"ja\":\"ja\",\"ko\":\"ko\",\"zh-CN\":\"zh-hans\",\"zh-SG\":\"zh-hans\",\"zh-Hans\":\"zh-hans\",\"zh-TW\":\"zh-hant\",\"zh-HK\":\"zh-hant\",\"zh-Hant\":\"zh-hant\"};\n    var c=L[tag]||L[String(tag).split(\"-\")[0]];\n    return c?[\"ui.language\",{value:c}]:null;"
        }
        "vectorcraft" => {
            "var L={\"en\":\"en\",\"zh-CN\":\"zh-hans\",\"zh-SG\":\"zh-hans\",\"zh-Hans\":\"zh-hans\",\"zh-TW\":\"zh-hant\",\"zh-HK\":\"zh-hant\",\"zh-Hant\":\"zh-hant\",\"ja\":\"ja\",\"ko\":\"ko\"};\n    var c=L[tag]||L[String(tag).split(\"-\")[0]];\n    return c?[\"app.language\",{lang:c}]:null;"
        }
        "gridcraft" => "return tag?[\"app.language.set\",{language:tag}]:null;",
        "figcraft" => "return tag?[\"pref.language\",{language:tag}]:null;",
        // DeckCraft has no wasm language command yet — `?lang=` is the boot channel.
        _ => "return null;",
    }
}

/// Drop every previously woven bridge script so reinstall / upgrade can replace slots.
fn strip_woven_bridge(html: &str) -> String {
    let mut s = html.to_string();
    let mut guard = 0;
    while guard < 8 {
        guard += 1;
        let lower = s.to_ascii_lowercase();
        let Some(mark) = lower.find("data-acowork-bridge") else {
            break;
        };
        let Some(script_open) = s[..mark].rfind("<script") else {
            break;
        };
        let close = "</script>";
        let Some(rel) = lower[mark..].find(close) else {
            break;
        };
        let end = mark + rel + close.len();
        s.replace_range(script_open..end, "");
    }
    s
}

/// True when a woven bridge is missing, has the ADR-127 no-op theme stub, or
/// still holds the host loader until fonts finish (slow open).
fn bridge_needs_theme_slots(html: &str, app_id: &str) -> bool {
    if !html.contains("data-acowork-bridge") {
        return true;
    }
    // Pre–finish-first bridge: `opened` waited on multi-MB TTCs.
    if html.contains("settleFonts(a,function(){finish(p);})") {
        return true;
    }
    let theme = bridge_theme_slot(app_id);
    if theme == "return null;" {
        // VectorCraft etc. — only the slow-open check above applies.
        return false;
    }
    // Old local weave stubbed every app; also catch a partial/corrupt inject.
    html.contains("function themeCommand(dark){return null;}")
        || !html.contains(theme.split('\n').next().unwrap_or(theme))
}

/// Render the Craft bridge template for `app_id` and inject it into the entry
/// HTML. Theme/lang slots come from [`bridge_theme_slot`] / [`bridge_lang_slot`]
/// so a local-origin iframe runs the same commands as the Gateway inject path.
fn weave_bridge(app_id: &str, index_html: &Path, fonts_base: &str) -> Result<(), String> {
    let raw = fs::read_to_string(index_html).map_err(|e| format!("read index.html: {e}"))?;
    if !bridge_needs_theme_slots(&raw, app_id) {
        return Ok(());
    }
    let base = fonts_base.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("fonts_base is required to weave a local UI cache".into());
    }
    // Escape for embedding inside a JS string literal.
    let base_js = serde_json::to_string(base).map_err(|e| e.to_string())?;
    let local_font_url = format!(
        "  function fontUrl(family){{\n    return {base_js}+\"/fonts/\"+encodeURIComponent(family);\n  }}"
    );
    let script = BRIDGE_TEMPLATE
        .replace("__APP__", app_id)
        .replace("__THEME__", bridge_theme_slot(app_id))
        .replace("__LANG__", bridge_lang_slot(app_id))
        .replace("__CAPTURE__", "  function captureDownloads(){}")
        .replace(STOCK_FONT_URL, &local_font_url);
    if script.contains(STOCK_FONT_URL) || !script.contains(&format!("return {base_js}+\"/fonts/\""))
    {
        // Template drift: refuse rather than ship a local UI that tofu-fonts.
        return Err("hosted-bridge.js fontUrl shape changed; update STOCK_FONT_URL".into());
    }
    // Drop Craft's static "Loading …" node — Desktop owns the boot splash.
    let cleaned = strip_package_loading(&strip_woven_bridge(&raw));
    let woven = inject_before_closing_tag(&cleaned, "head", &script)
        .or_else(|| inject_before_closing_tag(&cleaned, "body", &script))
        .unwrap_or_else(|| format!("{cleaned}\n{script}\n"));
    fs::write(index_html, woven).map_err(|e| format!("write bridged index.html: {e}"))
}

/// Remove every element whose `id` ends with `_loading` (e.g. `wordcraft_loading`).
/// Desktop paints its own splash; the package boot copy is dead weight.
fn strip_package_loading(html: &str) -> String {
    let mut s = html.to_string();
    let mut guard = 0;
    while guard < 32 {
        guard += 1;
        let lower = s.to_ascii_lowercase();
        let Some(id_at) = find_loading_id_attr(&lower) else {
            break;
        };
        let Some(open_start) = s[..id_at].rfind('<') else {
            break;
        };
        let after_lt = open_start + 1;
        let tag_len = s[after_lt..]
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(0);
        let tag = s[after_lt..after_lt + tag_len].to_ascii_lowercase();
        if tag.is_empty() || tag.starts_with('!') || tag.starts_with('/') {
            break;
        }
        let Some(gt_rel) = s[open_start..].find('>') else {
            break;
        };
        let open_end = open_start + gt_rel + 1;
        if s[open_start..open_end].trim_end().ends_with("/>") {
            s.replace_range(open_start..open_end, "");
            continue;
        }
        let close = format!("</{tag}>");
        if let Some(rel) = lower[open_end..].find(&close) {
            s.replace_range(open_start..open_end + rel + close.len(), "");
        } else {
            s.replace_range(open_start..open_end, "");
        }
    }
    s
}

/// Byte offset of `_loading` inside an `id="…_loading"` / `id='…_loading'` attr.
fn find_loading_id_attr(lower: &str) -> Option<usize> {
    let mut from = 0;
    while from < lower.len() {
        let Some(rel) = lower[from..].find("_loading") else {
            return None;
        };
        let at = from + rel;
        let after = at + "_loading".len();
        if after >= lower.len() {
            return None;
        }
        let end_q = lower.as_bytes()[after];
        if end_q != b'"' && end_q != b'\'' {
            from = after;
            continue;
        }
        let Some(open_q) = lower[..at].rfind(end_q as char) else {
            from = after;
            continue;
        };
        let head = lower[..open_q].trim_end();
        if !head.ends_with("id=") {
            from = after;
            continue;
        }
        let value = &lower[open_q + 1..after];
        if !value.is_empty()
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Some(at);
        }
        from = after;
    }
    None
}

fn inject_before_closing_tag(html: &str, tag: &str, snippet: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let needle = format!("</{tag}>");
    let idx = lower.find(&needle)?;
    let mut out = String::with_capacity(html.len() + snippet.len() + 1);
    out.push_str(&html[..idx]);
    out.push_str(snippet);
    out.push('\n');
    out.push_str(&html[idx..]);
    Some(out)
}

fn index_is_bridged(dir: &Path) -> bool {
    let Ok(html) = fs::read_to_string(dir.join("index.html")) else {
        return false;
    };
    html.contains("data-acowork-bridge")
}

async fn download_package(url: &str) -> Result<Vec<u8>, String> {
    let client = reqwest::Client::new();
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("download .app: {e}"))?
        .error_for_status()
        .map_err(|e| format!("download .app: {e}"))?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("download .app chunk: {e}"))?
    {
        if bytes.len() as u64 + chunk.len() as u64 > MAX_PACKAGE_BYTES {
            return Err("package exceeds 200 MB limit".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn install_bytes(
    app_id: &str,
    version: &str,
    bytes: &[u8],
    sha256: Option<&str>,
    fonts_base: &str,
) -> Result<String, String> {
    if let Some(expected) = sha256 {
        verify_sha256(bytes, expected)?;
    }
    let dest = version_dir(app_id, version)?;
    extract_ui_only(app_id, bytes, &dest, fonts_base)?;
    Ok(dest.to_string_lossy().into_owned())
}

// ── Tauri commands ──────────────────────────────────────────────────────────

#[tauri::command]
pub fn app_ui_status(app_id: String) -> Result<AppUiStatus, String> {
    validate_segment(&app_id, "app_id")?;
    let versions = list_versions(&app_id);
    let bytes = app_dir(&app_id)
        .map(|d| dir_size(&d))
        .unwrap_or(0);
    let hidden = read_hidden().contains(&app_id);
    Ok(AppUiStatus {
        app_id,
        versions,
        hidden,
        bytes,
    })
}

#[tauri::command]
pub fn app_ui_entry_path(app_id: String, version: String) -> Result<Option<String>, String> {
    let dir = version_dir(&app_id, &version)?;
    // Refuse an unbridged cache entry — AppFrame must fall back to Gateway.
    if index_is_bridged(&dir) {
        Ok(Some(dir.join("index.html").to_string_lossy().into_owned()))
    } else {
        Ok(None)
    }
}

/// Recover `{gateway}/api/apps/{id}` from a previously woven local bridge.
fn fonts_base_from_woven(html: &str) -> Option<String> {
    let marker = "+\"/fonts/\"+encodeURIComponent(family)";
    let at = html.find(marker)?;
    let before = &html[..at];
    let end_quote = before.rfind('"')?;
    let start_quote = before[..end_quote].rfind('"')?;
    let base = before[start_quote + 1..end_quote].trim();
    (!base.is_empty()).then(|| base.to_string())
}

/// Re-weave theme/lang slots when an older local cache still has the no-op stubs.
fn upgrade_bridge_slots(app_id: &str, dir: &Path) -> Result<(), String> {
    let index = dir.join("index.html");
    let Ok(html) = fs::read_to_string(&index) else {
        return Ok(());
    };
    if !bridge_needs_theme_slots(&html, app_id) {
        return Ok(());
    }
    let Some(fonts_base) = fonts_base_from_woven(&html) else {
        // Unrecoverable — treat as unbridged so AppFrame falls back to Gateway.
        return Ok(());
    };
    weave_bridge(app_id, &index, &fonts_base)
}

/// HTTP entry URL for a bridged cache tree (loopback static server).
#[tauri::command]
pub fn app_ui_entry_url(app_id: String, version: String) -> Result<Option<String>, String> {
    validate_segment(&app_id, "app_id")?;
    validate_segment(&version, "version")?;
    let dir = version_dir(&app_id, &version)?;
    if !index_is_bridged(&dir) {
        return Ok(None);
    }
    // In-place upgrade: caches woven before theme/lang slots were filled still
    // answer hello but never run view.dark / ui.theme.
    upgrade_bridge_slots(&app_id, &dir)?;
    if !index_is_bridged(&dir) {
        return Ok(None);
    }
    let port = ensure_ui_static_server()?;
    Ok(Some(format!(
        "http://127.0.0.1:{port}/{app_id}/{version}/index.html"
    )))
}

fn ensure_ui_static_server() -> Result<u16, String> {
    if let Some(port) = UI_STATIC_PORT.get() {
        return Ok(*port);
    }
    let root = cache_root()?;
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("bind ui static: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("ui static addr: {e}"))?
        .port();
    std::thread::Builder::new()
        .name("app-ui-static".into())
        .spawn(move || {
            for conn in listener.incoming() {
                let Ok(stream) = conn else { continue };
                let root = root.clone();
                let _ = std::thread::spawn(move || serve_ui_static(&root, stream));
            }
        })
        .map_err(|e| format!("spawn ui static: {e}"))?;
    let _ = UI_STATIC_PORT.set(port);
    Ok(port)
}

fn serve_ui_static(root: &Path, stream: std::net::TcpStream) {
    use std::io::{BufRead, BufReader};
    let mut stream = stream;
    let mut reader = BufReader::new(&stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    // Drain headers.
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() {
            return;
        }
        if line == "\r\n" || line == "\n" || line.is_empty() {
            break;
        }
    }
    // BufReader may have buffered past headers; re-use the socket for the body
    // write by taking the raw stream — request is fully consumed for GET/HEAD.
    drop(reader);
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    if method != "GET" && method != "HEAD" {
        let _ = write_simple(&mut stream, 405, "text/plain", b"method not allowed");
        return;
    }
    let path_only = target.split('?').next().unwrap_or("/");
    let decoded = percent_decode(path_only);
    let rel = decoded.trim_start_matches('/');
    if rel.is_empty() || rel.split(['/', '\\']).any(|p| p == "..") {
        let _ = write_simple(&mut stream, 404, "text/plain", b"not found");
        return;
    }
    let Ok(file_path) = safe_join_under(root, rel) else {
        let _ = write_simple(&mut stream, 404, "text/plain", b"not found");
        return;
    };
    let file_path = if file_path.is_dir() {
        file_path.join("index.html")
    } else {
        file_path
    };
    let Ok(mut file) = File::open(&file_path) else {
        let _ = write_simple(&mut stream, 404, "text/plain", b"not found");
        return;
    };
    let Ok(meta) = file.metadata() else {
        let _ = write_simple(&mut stream, 500, "text/plain", b"stat failed");
        return;
    };
    let mime = mime_for(&file_path);
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
        meta.len()
    );
    if stream.write_all(header.as_bytes()).is_err() {
        return;
    }
    if method == "GET" {
        let _ = std::io::copy(&mut file, &mut stream);
    }
}

fn write_simple(
    stream: &mut std::net::TcpStream,
    status: u16,
    mime: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let reason = match status {
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Error",
    };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)
}

fn mime_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "wasm" => "application/wasm",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        _ => "application/octet-stream",
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let h = (bytes[i + 1] as char).to_digit(16);
            let l = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (h, l) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[tauri::command]
pub fn app_ui_has_version(app_id: String, version: String) -> Result<bool, String> {
    let dir = version_dir(&app_id, &version)?;
    Ok(index_is_bridged(&dir))
}

#[tauri::command]
pub async fn app_ui_install_from_url(
    app_id: String,
    version: String,
    url: String,
    sha256: String,
    fonts_base: String,
) -> Result<String, String> {
    validate_segment(&app_id, "app_id")?;
    validate_segment(&version, "version")?;
    if url.trim().is_empty() {
        return Err("missing package url".into());
    }
    let bytes = download_package(url.trim()).await?;
    install_bytes(
        &app_id,
        &version,
        &bytes,
        Some(sha256.trim()),
        fonts_base.trim(),
    )
}

#[tauri::command]
pub fn app_ui_install_from_path(
    app_id: String,
    version: String,
    path: String,
    fonts_base: String,
    sha256: Option<String>,
) -> Result<String, String> {
    validate_segment(&app_id, "app_id")?;
    validate_segment(&version, "version")?;
    let meta = fs::metadata(&path).map_err(|e| format!("read package: {e}"))?;
    if meta.len() > MAX_PACKAGE_BYTES {
        return Err("package exceeds 200 MB limit".into());
    }
    let bytes = fs::read(&path).map_err(|e| format!("read package: {e}"))?;
    install_bytes(
        &app_id,
        &version,
        &bytes,
        sha256.as_deref(),
        fonts_base.trim(),
    )
}

/// Read a user-picked `.app` as a raw IPC `ArrayBuffer` (for host upload).
/// Prefer this over base64 / JSON number arrays for 17–77 MB packages.
#[tauri::command]
pub fn app_ui_read_package(path: String) -> Result<tauri::ipc::Response, String> {
    let meta = fs::metadata(&path).map_err(|e| format!("read package: {e}"))?;
    if meta.len() > MAX_PACKAGE_BYTES {
        return Err("package exceeds 200 MB limit".into());
    }
    let bytes = fs::read(&path).map_err(|e| format!("read package: {e}"))?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// `ui_install` from bytes already in the webview (e.g. the File used for a
/// local host install). Base64 on the wire — a JSON `Vec<u8>` number array
/// would freeze the main thread on a 17–77 MB `.app` (same rationale as
/// `save_clipboard_blob`).
#[tauri::command]
pub fn app_ui_install_from_bytes(
    app_id: String,
    version: String,
    fonts_base: String,
    data_base64: String,
    sha256: Option<String>,
) -> Result<String, String> {
    validate_segment(&app_id, "app_id")?;
    validate_segment(&version, "version")?;
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_base64.as_bytes())
        .map_err(|e| format!("invalid package base64: {e}"))?;
    if bytes.len() as u64 > MAX_PACKAGE_BYTES {
        return Err("package exceeds 200 MB limit".into());
    }
    install_bytes(
        &app_id,
        &version,
        &bytes,
        sha256.as_deref(),
        fonts_base.trim(),
    )
}

/// Newest bridged local version for an app (for `ui_stale` — keep old UI usable).
#[tauri::command]
pub fn app_ui_latest_version(app_id: String) -> Result<Option<String>, String> {
    validate_segment(&app_id, "app_id")?;
    Ok(list_versions(&app_id).into_iter().next_back())
}

#[tauri::command]
pub fn app_ui_uninstall(app_id: String, version: Option<String>) -> Result<(), String> {
    validate_segment(&app_id, "app_id")?;
    if let Some(v) = version {
        validate_segment(&v, "version")?;
        let dir = version_dir(&app_id, &v)?;
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|e| format!("ui_uninstall: {e}"))?;
        }
        // Drop empty app dir.
        if let Ok(app) = app_dir(&app_id)
            && app.exists()
            && fs::read_dir(&app).map(|mut i| i.next().is_none()).unwrap_or(false)
        {
            let _ = fs::remove_dir_all(&app);
        }
    } else {
        let dir = app_dir(&app_id)?;
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|e| format!("ui_uninstall: {e}"))?;
        }
    }
    Ok(())
}

#[tauri::command]
pub fn app_ui_set_hidden(app_id: String, hidden: bool) -> Result<(), String> {
    validate_segment(&app_id, "app_id")?;
    let mut set = read_hidden();
    if hidden {
        set.insert(app_id);
    } else {
        set.remove(&app_id);
    }
    write_hidden(&set)
}

#[tauri::command]
pub fn app_ui_list_hidden() -> Result<Vec<String>, String> {
    Ok(read_hidden().into_iter().collect())
}

#[tauri::command]
pub fn app_ui_cache_report(_app: AppHandle) -> Result<AppUiCacheReport, String> {
    let root = cache_root()?;
    let hidden = read_hidden();
    let mut apps = Vec::new();
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let Some(app_id) = entry.file_name().into_string().ok() else {
                continue;
            };
            if validate_segment(&app_id, "app_id").is_err() {
                continue;
            }
            let versions = list_versions(&app_id);
            let bytes = dir_size(&entry.path());
            apps.push(AppUiStatus {
                hidden: hidden.contains(&app_id),
                app_id,
                versions,
                bytes,
            });
        }
    }
    apps.sort_by(|a, b| a.app_id.cmp(&b.app_id));
    let bytes = apps.iter().map(|a| a.bytes).sum();
    Ok(AppUiCacheReport { bytes, apps })
}

/// Host-package nav icon as a `data:` URL (`assets/icon.png` etc. under the
/// current install). Manifest `icon` is often a short name (`"wordcraft"`),
/// so the Desktop list cannot `<img>` it directly — this reads the file the
/// host install already extracted.
#[tauri::command]
pub fn app_host_icon_data_url(app_id: String) -> Result<Option<String>, String> {
    validate_segment(&app_id, "app_id")?;
    let app_dir = home_acowork()?
        .join("acowork-apps")
        .join("apps")
        .join(&app_id);
    let state_path = app_dir.join("state.json");
    let state_text = match fs::read_to_string(&state_path) {
        Ok(t) => t,
        Err(_) => return Ok(None),
    };
    let state: serde_json::Value = serde_json::from_str(&state_text)
        .map_err(|e| format!("parse {}: {e}", state_path.display()))?;
    let current = state
        .get("current")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "state.json missing current".to_string())?;
    validate_segment(current, "version")?;
    let assets = app_dir.join("versions").join(current).join("assets");
    const CANDIDATES: &[&str] = &[
        "icon.png",
        "icon.svg",
        "icon.webp",
        "icon.ico",
        "icon.jpg",
        "icon.jpeg",
    ];
    for name in CANDIDATES {
        let path = assets.join(name);
        if !path.is_file() {
            continue;
        }
        let bytes = fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
            continue;
        }
        let ext = Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let mime = match ext.as_str() {
            "png" => "image/png",
            "svg" => "image/svg+xml",
            "webp" => "image/webp",
            "ico" => "image/x-icon",
            "jpg" | "jpeg" => "image/jpeg",
            _ => continue,
        };
        use base64::Engine as _;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        return Ok(Some(format!("data:{mime};base64,{encoded}")));
    }
    Ok(None)
}

#[tauri::command]
pub fn app_ui_clear_all() -> Result<u64, String> {
    let root = cache_root()?;
    let before = dir_size(&root);
    // Keep hidden.json — hide preference is not cache.
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.file_name().and_then(|n| n.to_str()) == Some(HIDDEN_FILE) {
                continue;
            }
            if p.is_dir() {
                let _ = fs::remove_dir_all(&p);
            } else {
                let _ = fs::remove_file(&p);
            }
        }
    }
    Ok(before.saturating_sub(dir_size(&root)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn sample_app_zip() -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut zip = ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default();
            zip.start_file("app.toml", opts).unwrap();
            zip.write_all(b"id='demo'\n").unwrap();
            zip.start_file("bin/demo.exe", opts).unwrap();
            zip.write_all(b"MZ").unwrap();
            zip.start_file("ui/index.html", opts).unwrap();
            zip.write_all(b"<html>ok</html>").unwrap();
            zip.start_file("ui/app.js", opts).unwrap();
            zip.write_all(b"console.log(1)").unwrap();
            zip.finish().unwrap();
        }
        buf
    }

    #[test]
    fn extract_ui_only_keeps_ui_drops_bin_and_weaves_bridge() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("1.0.0");
        let bytes = sample_app_zip();
        let fonts = "http://127.0.0.1:19876/api/apps/demo";
        extract_ui_only("demo", &bytes, &dest, fonts).unwrap();
        assert!(dest.join("index.html").is_file());
        assert!(dest.join("app.js").is_file());
        assert!(!dest.join("bin").exists());
        assert!(!dest.join("app.toml").exists());
        let html = fs::read_to_string(dest.join("index.html")).unwrap();
        assert!(html.contains("data-acowork-bridge"));
        assert!(html.contains("var APP=\"demo\""));
        // The bridge composes the URL at call time (`"<base>"+"/fonts/"`), so
        // the base is asserted through the same reader the re-weave path uses.
        assert_eq!(fonts_base_from_woven(&html).as_deref(), Some(fonts));
        assert!(!html.contains("indexOf(\"/ui/\")"));
        assert!(index_is_bridged(&dest));
    }

    #[test]
    fn weave_fills_deckcraft_theme_slot_and_upgrades_noop_stub() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("1.0.0");
        fs::create_dir_all(&dest).unwrap();
        let index = dest.join("index.html");
        let fonts = "http://127.0.0.1:19876/api/apps/deckcraft";
        // Simulate the old ADR-127 local weave (theme/lang stubbed to null).
        let stub = BRIDGE_TEMPLATE
            .replace("__APP__", "deckcraft")
            .replace("__THEME__", "return null;")
            .replace("__LANG__", "return null;")
            .replace("__CAPTURE__", "  function captureDownloads(){}")
            .replace(
                STOCK_FONT_URL,
                &format!(
                    "  function fontUrl(family){{\n    return \"{fonts}\"+\"/fonts/\"+encodeURIComponent(family);\n  }}"
                ),
            );
        fs::write(&index, format!("<html><head></head><body>{stub}</body></html>")).unwrap();
        assert!(bridge_needs_theme_slots(
            &fs::read_to_string(&index).unwrap(),
            "deckcraft"
        ));
        upgrade_bridge_slots("deckcraft", &dest).unwrap();
        let html = fs::read_to_string(&index).unwrap();
        assert!(html.contains("view.dark"));
        assert!(!html.contains("function themeCommand(dark){return null;}"));
        assert!(!bridge_needs_theme_slots(&html, "deckcraft"));
        assert_eq!(
            fonts_base_from_woven(&html).as_deref(),
            Some("http://127.0.0.1:19876/api/apps/deckcraft")
        );
    }

    #[test]
    fn extract_ui_only_refuses_absolute_zip_paths() {
        let mut buf = Vec::new();
        {
            let mut zip = ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default();
            zip.start_file("ui/index.html", opts).unwrap();
            zip.write_all(b"<html></html>").unwrap();
            // Windows-style absolute path under ui/ — must not escape staging.
            zip.start_file("ui/C:/Windows/Temp/evil.js", opts).unwrap();
            zip.write_all(b"evil").unwrap();
            zip.finish().unwrap();
        }
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("1.0.0");
        let err = extract_ui_only("demo", &buf, &dest, "http://gw/api/apps/demo").unwrap_err();
        assert!(err.contains("zip-slip"), "{err}");
        assert!(!dest.exists());
    }

    #[test]
    fn index_is_bridged_requires_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let unwoven = tmp.path().join("0.9.0");
        fs::create_dir_all(&unwoven).unwrap();
        fs::write(unwoven.join("index.html"), b"<html>raw</html>").unwrap();
        assert!(!index_is_bridged(&unwoven));
        let woven = tmp.path().join("1.0.0");
        fs::create_dir_all(&woven).unwrap();
        fs::write(
            woven.join("index.html"),
            b"<html><script data-acowork-bridge></script></html>",
        )
        .unwrap();
        assert!(index_is_bridged(&woven));
    }

    #[test]
    fn ui_cache_control_style_version_segment_rejects_traversal() {
        assert!(validate_segment("1.0.0", "version").is_ok());
        assert!(validate_segment("../x", "version").is_err());
        assert!(validate_segment("a/b", "app_id").is_err());
        assert!(safe_join_under(Path::new("/tmp/stage"), "C:/x").is_err());
        assert!(safe_join_under(Path::new("/tmp/stage"), "../x").is_err());
        assert!(safe_join_under(Path::new("/tmp/stage"), "assets/app.js").is_ok());
    }

    #[test]
    fn strip_package_loading_drops_craft_boot_div() {
        let html = r#"<!DOCTYPE html><html><body>
<div id="wordcraft_loading">Loading&nbsp;WordCraft...</div>
<canvas id="wordcraft_canvas"></canvas>
</body></html>"#;
        let out = strip_package_loading(html);
        assert!(!out.contains("wordcraft_loading"), "{out}");
        assert!(!out.contains("Loading"), "{out}");
        assert!(out.contains("wordcraft_canvas"), "{out}");
    }
}
