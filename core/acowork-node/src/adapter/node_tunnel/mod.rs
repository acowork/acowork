//! Node-side reverse tunnel dialer (ADR-134).
//!
//! Lives in `adapter/` (transport I/O): dials `--gateway-tunnel` as a yamux
//! Client, runs the Hello/Challenge/Proof handshake, then
//! `copy_bidirectional`s Gateway-opened streams:
//! - `STREAM_TAG_HTTP` → `127.0.0.1:{proxy_port}`
//! - `STREAM_TAG_MQTT` → a stable loopback MQTT bridge the Node MQTT client dials

mod dial;

pub use dial::{NodeTunnelHandle, spawn_node_tunnel};
