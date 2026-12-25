//! The Node's Gateway link (ADR-134 + ADR-136).
//!
//! Lives in `adapter/` (transport I/O): a pair of **stable local bridge
//! ports** in front of a swappable upstream.
//!
//! - Upstream `Direct` (loopback / LAN Gateway): each local connection is
//!   forwarded as plain TCP to the Gateway's MQTT (`:mqtt`) or HTTP
//!   (`:mqtt + 1`) listener.
//! - Upstream `Tunnel` (ADR-134, Gateway reached over the relay): dials
//!   `--gateway-tunnel` as a yamux Client, runs the Hello/Challenge/Proof
//!   handshake, then
//!   - `STREAM_TAG_HTTP` → `127.0.0.1:{proxy_port}` (Gateway-opened),
//!   - `STREAM_TAG_MQTT` ← the stable loopback MQTT bridge (Node-opened),
//!   - `STREAM_TAG_GATEWAY_HTTP` ← the stable loopback HTTP bridge the
//!     Runtimes' `--gateway-http-base` points at (Node-opened).
//!
//! The bridge ports are persisted across Node restarts (ADR-134) and stay
//! bound across an upstream swap (ADR-136), so neither a reconnect nor a
//! Gateway address change moves what the Runtimes and the Node's own MQTT
//! client dial.

mod dial;

pub use dial::{GatewayLinkHandle, GatewayUpstream, spawn_gateway_link};
