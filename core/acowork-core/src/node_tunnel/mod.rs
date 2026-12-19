//! Node data-plane reverse tunnel (ADR-134).
//!
//! Sibling of [`crate::relay`]: reuses the yamux driver, WebSocket byte-stream
//! adapter, idle timeout and stream tags, but speaks a **separate** control
//! protocol so a Node↔Gateway handshake cannot be confused with (or signed
//! for) the Gateway↔relay tunnel.
//!
//! Role inversion vs design 24: here the **Gateway opens data streams** toward
//! the Node; the Node dials outbound and `copy_bidirectional`s each tagged
//! stream onto a local listener (`:19900` for HTTP, a loopback MQTT bridge
//! for control-plane traffic).

pub mod proto;
pub mod tuning;

pub use proto::{
    ControlFrame, Frame, PROTO_VERSION, decode_pubkey, encode_frame, encode_pubkey,
    generate_device_seed, generate_nonce, read_control_frame, read_control_frame_known, sign_nonce,
    verify_nonce_sig, write_control_frame,
};
