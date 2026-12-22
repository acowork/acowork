//! Node-tunnel control protocol (ADR-134 §5.1).
//!
//! Frames are newline-delimited JSON on yamux stream 0:
//!
//! ```text
//! Node → Gateway:  Hello { node_id, pubkey, proto, caps, credential? }
//! Gateway → Node:  Challenge { nonce }
//! Node → Gateway:  Proof { sig }          (Ed25519 over PROOF_PREFIX || nonce)
//! Gateway → Node:  Ok | Rejected { reason }
//! ```
//!
//! Afterwards both sides exchange Ping/Pong; silence longer than
//! [`crate::relay::PIPE_IDLE_TIMEOUT`] tears the tunnel down.
//!
//! First-connect enrollment is TOFU on `(node_id → pubkey)` at the Gateway;
//! an enrollment that presents a `device_pubkey` pins it as well (and must
//! match an existing pin). The private key never leaves the Node.
//!
//! Stream direction is decided by the first-byte stream tag, not by this
//! module: the control stream is opened by the Node, `STREAM_TAG_HTTP`
//! streams are opened by the Gateway, and `STREAM_TAG_MQTT` /
//! `STREAM_TAG_GATEWAY_HTTP` streams are opened by the Node (a reconnect is
//! simply one more stream).

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};

/// Domain-separation prefix — MUST differ from `acowork-relay-proof:`.
const PROOF_PREFIX: &[u8] = b"acowork-node-tunnel-proof:";

/// Control-protocol version spoken by this build.
pub const PROTO_VERSION: u16 = 1;

/// Oldest control-protocol version this build still accepts.
pub const MIN_SUPPORTED_PROTO: u16 = 1;

/// Whether a peer speaking `version` can be served.
pub fn proto_is_supported(version: u16) -> bool {
    (MIN_SUPPORTED_PROTO..=PROTO_VERSION).contains(&version)
}

/// Rejection reason when a peer announces an unsupported `proto`.
pub const REASON_UNSUPPORTED_PROTO: &str = "unsupported protocol version";

/// Rejection reason when Hello carries no credential at all.
pub const REASON_CREDENTIAL_REQUIRED: &str = "credential required";

/// Rejection reason when Hello's credential matches neither the node's
/// long-lived token nor a live enrollment token bound to it.
pub const REASON_INVALID_CREDENTIAL: &str = "invalid credential";

/// Rejection reason when Hello's pubkey does not match the pinned one.
pub const REASON_PUBKEY_MISMATCH: &str = "pubkey mismatch";

/// Rejection reason when the proof signature fails.
pub const REASON_BAD_PROOF: &str = "bad proof";

/// One control frame on the node-tunnel control stream.
///
/// Wire format: `{"type":"snake_case_variant", ...}` — one JSON document per
/// `\n`-terminated line.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlFrame {
    /// Node → Gateway: identify the node and claim the tunnel.
    Hello {
        node_id: String,
        /// Ed25519 public key, URL-safe base64 (raw 32 bytes).
        pubkey: String,
        #[serde(default = "default_proto")]
        proto: u16,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        caps: Vec<String>,
        /// ADR-055 Phase 5a credential: the Node's long-lived `node_token`,
        /// or its one-time enrollment token before the first enroll reply
        /// swaps it in. `None` only comes from a pre-credential Node build
        /// and is `Rejected` by current Gateways.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        credential: Option<String>,
    },
    /// Gateway → Node: single-use challenge (URL-safe base64, 32 bytes).
    Challenge { nonce: String },
    /// Node → Gateway: Ed25519 signature over `PROOF_PREFIX || nonce`.
    Proof { sig: String },
    /// Gateway → Node: handshake accepted.
    Ok {
        /// Suggested Ping interval (seconds). Soft hint; hard ceiling is
        /// [`crate::relay::PIPE_IDLE_TIMEOUT`].
        keepalive_s: u64,
        #[serde(default = "default_proto")]
        proto: u16,
    },
    /// Gateway → Node: handshake rejected; tunnel closes right after.
    Rejected { reason: String },
    /// Either side: liveness probe. `ts_ms` is the sender's Unix-millis clock.
    Ping { ts_ms: u64 },
    /// Reply to [`ControlFrame::Ping`], echoing `ts_ms`.
    Pong { ts_ms: u64 },
    /// Gateway → Node: this tunnel is superseded / shutting down.
    Goaway { reason: String },
}

fn default_proto() -> u16 {
    PROTO_VERSION
}

/// Encode one frame as an ndjson line (with trailing `\n`).
pub fn encode_frame(frame: &ControlFrame) -> Result<String, serde_json::Error> {
    let mut line = serde_json::to_string(frame)?;
    line.push('\n');
    Ok(line)
}

/// Decode one frame from a single ndjson line.
pub fn decode_frame(line: &str) -> Result<ControlFrame, serde_json::Error> {
    serde_json::from_str(line.trim())
}

/// Max accepted length of one ndjson control line (bytes).
pub const MAX_CONTROL_LINE: usize = 8 * 1024;

/// Outcome of reading one line off the control stream.
#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    Known(ControlFrame),
    /// Well-formed JSON with an unknown `type` — skip and keep the tunnel.
    UnknownFrame,
}

/// Read one ndjson control frame (lenient on unknown types).
pub async fn read_control_frame<S>(stream: &mut S) -> Result<Frame, String>
where
    S: futures_util::io::AsyncRead + Unpin,
{
    let line = read_control_line(stream).await?;
    match decode_frame(&line) {
        Ok(frame) => Ok(Frame::Known(frame)),
        Err(e) => match serde_json::from_str::<serde_json::Value>(&line) {
            Ok(value) if value.get("type").is_some() => Ok(Frame::UnknownFrame),
            _ => Err(format!("invalid control frame: {e}")),
        },
    }
}

/// Read until a known frame arrives.
pub async fn read_control_frame_known<S>(stream: &mut S) -> Result<ControlFrame, String>
where
    S: futures_util::io::AsyncRead + Unpin,
{
    loop {
        match read_control_frame(stream).await? {
            Frame::Known(frame) => return Ok(frame),
            Frame::UnknownFrame => continue,
        }
    }
}

async fn read_control_line<S>(stream: &mut S) -> Result<String, String>
where
    S: futures_util::io::AsyncRead + Unpin,
{
    use futures_util::io::AsyncReadExt as _;
    let mut line = Vec::new();
    loop {
        let mut byte = [0u8; 1];
        let n = stream.read(&mut byte).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("control stream closed mid-frame".into());
        }
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
        if line.len() > MAX_CONTROL_LINE {
            return Err(format!("control line exceeds {MAX_CONTROL_LINE} bytes"));
        }
    }
    std::str::from_utf8(&line)
        .map(str::to_owned)
        .map_err(|e| e.to_string())
}

/// Write one ndjson control frame and flush.
pub async fn write_control_frame<W>(stream: &mut W, frame: &ControlFrame) -> Result<(), String>
where
    W: futures_util::io::AsyncWrite + Unpin,
{
    use futures_util::io::AsyncWriteExt as _;
    let line = encode_frame(frame).map_err(|e| e.to_string())?;
    stream
        .write_all(line.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    stream.flush().await.map_err(|e| e.to_string())?;
    Ok(())
}

/// Fresh single-use challenge nonce (URL-safe base64, 32 bytes).
pub fn generate_nonce() -> String {
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes);
    B64.encode(bytes)
}

/// Fresh device keypair seed (raw 32 bytes).
pub fn generate_device_seed() -> [u8; 32] {
    let mut seed = [0u8; 32];
    rand::fill(&mut seed);
    seed
}

/// Encode a device public key for the wire (raw 32 bytes → URL-safe base64).
pub fn encode_pubkey(key: &VerifyingKey) -> String {
    B64.encode(key.as_bytes())
}

/// Decode a device public key from the wire representation.
pub fn decode_pubkey(s: &str) -> Result<VerifyingKey, String> {
    let bytes: [u8; 32] = B64
        .decode(s)
        .map_err(|e| format!("invalid pubkey base64: {e}"))?
        .try_into()
        .map_err(|v: Vec<u8>| format!("pubkey must be 32 bytes, got {}", v.len()))?;
    VerifyingKey::from_bytes(&bytes).map_err(|e| format!("invalid pubkey: {e}"))
}

/// Sign a challenge nonce: Ed25519 over `PROOF_PREFIX || nonce`.
pub fn sign_nonce(key: &SigningKey, nonce: &str) -> String {
    let mut payload = Vec::with_capacity(PROOF_PREFIX.len() + nonce.len());
    payload.extend_from_slice(PROOF_PREFIX);
    payload.extend_from_slice(nonce.as_bytes());
    B64.encode(key.sign(&payload).to_bytes())
}

/// Verify a challenge-nonce signature.
pub fn verify_nonce_sig(key: &VerifyingKey, nonce: &str, sig_b64: &str) -> bool {
    let Ok(sig_bytes) = B64.decode(sig_b64) else {
        return false;
    };
    let Ok(sig) = Signature::from_slice(&sig_bytes) else {
        return false;
    };
    let mut payload = Vec::with_capacity(PROOF_PREFIX.len() + nonce.len());
    payload.extend_from_slice(PROOF_PREFIX);
    payload.extend_from_slice(nonce.as_bytes());
    key.verify(&payload, &sig).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(frame: ControlFrame) {
        let line = encode_frame(&frame).unwrap();
        assert!(line.ends_with('\n'));
        let back = decode_frame(&line).unwrap();
        assert_eq!(back, frame);
    }

    #[test]
    fn frames_roundtrip() {
        roundtrip(ControlFrame::Hello {
            node_id: "0f1e2d3c-4b5a-4678-9abc-def012345678".into(),
            pubkey: "pub".into(),
            proto: PROTO_VERSION,
            caps: vec!["http".into()],
            credential: Some("cred".into()),
        });
        roundtrip(ControlFrame::Hello {
            node_id: "0f1e2d3c-4b5a-4678-9abc-def012345678".into(),
            pubkey: "pub".into(),
            proto: PROTO_VERSION,
            caps: vec![],
            credential: None,
        });
        roundtrip(ControlFrame::Challenge { nonce: "n".into() });
        roundtrip(ControlFrame::Proof { sig: "s".into() });
        roundtrip(ControlFrame::Ok {
            keepalive_s: 30,
            proto: PROTO_VERSION,
        });
        roundtrip(ControlFrame::Rejected {
            reason: "bad proof".into(),
        });
        roundtrip(ControlFrame::Ping { ts_ms: 1 });
        roundtrip(ControlFrame::Pong { ts_ms: 1 });
        roundtrip(ControlFrame::Goaway {
            reason: "superseded".into(),
        });
    }

    #[test]
    fn hello_without_credential_still_decodes() {
        // Rolling upgrade: a pre-credential Node omits the field entirely and
        // must still decode (then be rejected by the credential gate).
        let line = r#"{"type":"hello","node_id":"n","pubkey":"p"}"#;
        assert_eq!(
            decode_frame(line).unwrap(),
            ControlFrame::Hello {
                node_id: "n".into(),
                pubkey: "p".into(),
                proto: PROTO_VERSION,
                caps: vec![],
                credential: None,
            }
        );
    }

    #[test]
    fn proof_roundtrip_and_domain_separation() {
        let seed = generate_device_seed();
        let sk = SigningKey::from_bytes(&seed);
        let vk = sk.verifying_key();
        let nonce = generate_nonce();
        let sig = sign_nonce(&sk, &nonce);
        assert!(verify_nonce_sig(&vk, &nonce, &sig));
        assert!(!verify_nonce_sig(&vk, "wrong-nonce", &sig));

        // A signature over the relay prefix must NOT verify under ours.
        let relay_prefix = b"acowork-relay-proof:";
        let mut payload = Vec::new();
        payload.extend_from_slice(relay_prefix);
        payload.extend_from_slice(nonce.as_bytes());
        let relay_shaped = B64.encode(sk.sign(&payload).to_bytes());
        assert!(
            !verify_nonce_sig(&vk, &nonce, &relay_shaped),
            "relay-prefix signature must not verify as a node-tunnel proof"
        );
    }

    #[test]
    fn unknown_type_is_skipped() {
        let line = r#"{"type":"future_frame","x":1}"#;
        assert!(decode_frame(line).is_err());
        let value: serde_json::Value = serde_json::from_str(line).unwrap();
        assert!(value.get("type").is_some());
    }

    #[test]
    fn proto_bounds() {
        assert!(proto_is_supported(1));
        assert!(!proto_is_supported(0));
        assert!(!proto_is_supported(99));
    }
}
