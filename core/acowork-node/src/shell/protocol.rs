//! The shell channel's frame protocol — pure data model (ADR-130 §5.2/§5.3).
//!
//! Encoding rules, both of which the Gateway relies on:
//!
//! - **binary frame** = raw bytes. Upward that is stdin (the PTY merges
//!   stderr into the output, so there is no second downstream type), no
//!   encoding, no escaping.
//! - **text frame** = exactly one UTF-8 JSON control object.
//!
//! Nothing here touches the PTY, axum or a socket: this module is the frame
//! vocabulary and the two clamp/parse helpers, so it can be property-tested
//! on its own and the answer to "what is on the wire" is one file.
//!
//! Forward compatibility (ADR-130 D5): an unknown `t` is **ignored, not
//! fatal** — that is what lets a newer node add a control message without
//! breaking an older Desktop, or the reverse.
//!
//! The version bit is `ready.proto` (currently 1) and nothing else. Changing
//! the meaning of a binary frame requires bumping it.

use serde::{Deserialize, Serialize};

use super::limits::{COLS_RANGE, DEFAULT_COLS, DEFAULT_ROWS, ROWS_RANGE};

/// What the protocol speaks. Only `ready.proto` is negotiated; a client that
/// sees a higher value uses the subset it knows.
pub const PROTO_VERSION: u8 = 1;

/// A control message from the client (Desktop).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientFrame {
    /// Terminal geometry changed. Clamped by the node, not trusted.
    Resize { cols: u16, rows: u16 },
    /// Optional application-level heartbeat, for clients that cannot send a
    /// WS ping frame (a browser cannot). Answered with the same `ts`.
    Ping { ts: u64 },
}

/// A control message to the client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ServerFrame {
    /// First frame of every session, always present.
    Ready {
        session_id: String,
        /// Display name of the shell that was spawned (`bash`, `pwsh`, …).
        shell: String,
        cwd: String,
        proto: u8,
    },
    /// Last frame of every session, always present.
    Exit {
        /// `None` when the child was killed before it could report one.
        code: Option<i32>,
        reason: ExitReason,
    },
    /// Used only after a successful upgrade, when the session cannot start.
    Error { code: ErrorCode, message: String },
    Pong { ts: u64 },
}

/// Why a session ended. Rendered verbatim to the user, so the vocabulary is
/// closed (ADR-130 §4.2 has one row per value).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitReason {
    /// The shell itself exited (`exit`, `Ctrl-D`, a crash in the shell).
    ShellExited,
    /// Idle, hard lifetime, or a missing pong — the session was reclaimed.
    IdleTimeout,
    /// The client closed the window / dropped the connection.
    ClientClosed,
    /// The node is shutting down normally.
    NodeShutdown,
    /// Killed from the session list by the owner.
    Killed,
}

/// Machine-readable failure code (ADR-130 §5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The PTY or the shell process could not be started.
    ShellSpawnFailed,
    /// The PTY read/write loop failed mid-session.
    PtyIoError,
    /// A frame exceeded the ceiling (also signalled as close 1009).
    FrameTooLarge,
    /// The session table lost the session (should not happen; defensive).
    SessionLost,
}

/// Decode one client text frame.
///
/// `None` means "not a control message I know": malformed JSON, a missing or
/// unknown `t`, or fields of the wrong type. The caller **ignores** it and
/// keeps the session — a protocol mismatch must not cost the user their
/// terminal (ADR-130 §5.2).
pub fn decode_client_text(raw: &str) -> Option<ClientFrame> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    match value.get("t").and_then(|t| t.as_str())? {
        "resize" => {
            let cols = value.get("cols").and_then(|v| v.as_u64())? as u16;
            let rows = value.get("rows").and_then(|v| v.as_u64())? as u16;
            let (cols, rows) = clamp_size(cols, rows);
            Some(ClientFrame::Resize { cols, rows })
        }
        "ping" => value
            .get("ts")
            .and_then(|v| v.as_u64())
            .map(|ts| ClientFrame::Ping { ts }),
        _ => None,
    }
}

/// Encode one server control frame. Fails only on a serialisation bug
/// (the enum has no non-serialisable variants), so the caller may treat an
/// error as "no control frame to send" and still close cleanly.
pub fn encode_server(frame: &ServerFrame) -> Option<String> {
    serde_json::to_string(frame).ok()
}

/// Clamp a requested geometry into the supported range.
///
/// The client measures its own DOM, so the values are plausible but not
/// trustworthy: a tiny window would give the shell a 1-column terminal (many
/// programs misbehave), and a huge one would allocate row buffers per
/// program.
pub fn clamp_size(cols: u16, rows: u16) -> (u16, u16) {
    (
        cols.clamp(COLS_RANGE.0, COLS_RANGE.1),
        rows.clamp(ROWS_RANGE.0, ROWS_RANGE.1),
    )
}

/// Parse `?cols=&rows=` from the upgrade query string.
///
/// Missing or unparsable ⇒ the 80×24 default: the client sends its geometry
/// immediately afterwards with a `resize` frame, so guessing never sticks.
pub fn parse_size_query(query: Option<&str>) -> (u16, u16) {
    let Some(query) = query else {
        return (DEFAULT_COLS, DEFAULT_ROWS);
    };
    let mut cols = None;
    let mut rows = None;
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        match key {
            "cols" => cols = value.parse::<u16>().ok(),
            "rows" => rows = value.parse::<u16>().ok(),
            _ => {}
        }
    }
    clamp_size(
        cols.unwrap_or(DEFAULT_COLS),
        rows.unwrap_or(DEFAULT_ROWS),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_round_trips_and_clamps() {
        assert_eq!(
            decode_client_text(r#"{"t":"resize","cols":163,"rows":42}"#),
            Some(ClientFrame::Resize {
                cols: 163,
                rows: 42
            })
        );
        // Out-of-range values are clamped, not rejected: a hostile or broken
        // client must not be able to pick the geometry.
        assert_eq!(
            decode_client_text(r#"{"t":"resize","cols":1,"rows":9999}"#),
            Some(ClientFrame::Resize {
                cols: COLS_RANGE.0,
                rows: ROWS_RANGE.1
            })
        );
    }

    #[test]
    fn unknown_or_malformed_text_is_ignored() {
        // Unknown `t` — a newer client's message, or junk.
        assert_eq!(decode_client_text(r#"{"t":"future_thing","x":1}"#), None);
        // Malformed JSON.
        assert_eq!(decode_client_text("not json"), None);
        // Missing fields.
        assert_eq!(decode_client_text(r#"{"t":"resize"}"#), None);
        assert_eq!(decode_client_text(r#"{"t":"ping"}"#), None);
        // Wrong type for a field.
        assert_eq!(decode_client_text(r#"{"t":"ping","ts":"soon"}"#), None);
    }

    #[test]
    fn ping_round_trips() {
        assert_eq!(
            decode_client_text(r#"{"t":"ping","ts":1712345678}"#),
            Some(ClientFrame::Ping { ts: 1712345678 })
        );
    }

    #[test]
    fn server_frames_carry_the_documented_tag_and_fields() {
        let ready = encode_server(&ServerFrame::Ready {
            session_id: "s-1".into(),
            shell: "bash".into(),
            cwd: "/home/me".into(),
            proto: PROTO_VERSION,
        })
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&ready).unwrap();
        assert_eq!(value["t"], "ready");
        assert_eq!(value["session_id"], "s-1");
        assert_eq!(value["shell"], "bash");
        assert_eq!(value["cwd"], "/home/me");
        assert_eq!(value["proto"], 1);

        // `code` is explicitly nullable — the client must be able to tell
        // "killed before it reported one" from "exit 0".
        let exit = encode_server(&ServerFrame::Exit {
            code: None,
            reason: ExitReason::Killed,
        })
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&exit).unwrap();
        assert_eq!(value["t"], "exit");
        assert!(value["code"].is_null());
        assert_eq!(value["reason"], "killed");

        // Every enum value is snake_case on the wire; the Desktop switches on
        // these strings verbatim.
        for (reason, text) in [
            (ExitReason::ShellExited, "shell_exited"),
            (ExitReason::IdleTimeout, "idle_timeout"),
            (ExitReason::ClientClosed, "client_closed"),
            (ExitReason::NodeShutdown, "node_shutdown"),
            (ExitReason::Killed, "killed"),
        ] {
            let json = encode_server(&ServerFrame::Exit { code: Some(0), reason }).unwrap();
            assert!(json.contains(text), "{json} must carry `{text}`");
        }
        for (code, text) in [
            (ErrorCode::ShellSpawnFailed, "shell_spawn_failed"),
            (ErrorCode::PtyIoError, "pty_io_error"),
            (ErrorCode::FrameTooLarge, "frame_too_large"),
            (ErrorCode::SessionLost, "session_lost"),
        ] {
            let json = encode_server(&ServerFrame::Error {
                code,
                message: "x".into(),
            })
            .unwrap();
            assert!(json.contains(text), "{json} must carry `{text}`");
        }
    }

    #[test]
    fn size_query_defaults_and_parses() {
        assert_eq!(parse_size_query(None), (DEFAULT_COLS, DEFAULT_ROWS));
        assert_eq!(parse_size_query(Some("")), (DEFAULT_COLS, DEFAULT_ROWS));
        assert_eq!(
            parse_size_query(Some("cols=120&rows=40")),
            (120, 40)
        );
        // A partial or garbage query falls back per field.
        assert_eq!(
            parse_size_query(Some("cols=120&rows=abc")),
            (120, DEFAULT_ROWS)
        );
        assert_eq!(
            parse_size_query(Some("access_token=zzz&cols=0&rows=0")),
            (COLS_RANGE.0, ROWS_RANGE.0)
        );
    }

    #[test]
    fn clamp_boundaries() {
        assert_eq!(clamp_size(19, 4), (20, 5));
        assert_eq!(clamp_size(20, 5), (20, 5));
        assert_eq!(clamp_size(500, 200), (500, 200));
        assert_eq!(clamp_size(501, 201), (500, 200));
        assert_eq!(clamp_size(0, 0), (20, 5));
        assert_eq!(clamp_size(u16::MAX, u16::MAX), (500, 200));
    }
}