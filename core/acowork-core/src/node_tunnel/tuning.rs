//! yamux tuning for the node reverse tunnel (ADR-134 §7 P3).
//!
//! Both ends must agree on the shape of the connection, and both ends must be
//! bounded: the Gateway's `/node-tunnel` sits outside the bearer gate, so an
//! unbounded receive window is a memory-exhaustion lever for any peer that
//! can reach the port.
//!
//! | knob | yamux default | here | why |
//! |---|---|---|---|
//! | `max_num_streams` | 512 | **256** | A single Node hosts its own MQTT bridge plus every Runtime's MQTT bridge (17 for 16 agents) and each Runtime may hold several Runtime→Gateway HTTP bridges: up to 64 MQTT bridges + 128 callback HTTP bridges + 32 Gateway-opened in-flight HTTP + keep-alive/idle headroom. 256 keeps headroom while staying below yamux's 512 default. |
//! | `max_connection_receive_window` | 1 GiB | **128 MiB** | Must be ≥ 256 KiB × `max_num_streams` (64 MiB); 128 MiB leaves room for autotuning while bounding one tunnel's buffered bytes — and with [`crate::node_tunnel::tuning::MAX_STREAMS`] the per-tunnel ceiling is a number an operator can multiply. |
//! | `split_send_size` | 16 KiB | **32 KiB** | Halves the frame count on a large workspace upload. Not larger: yamux drives every stream through one task, so one frame is the head-of-line delay for the others (32 KiB at 10 MB/s ≈ 3 ms). |

use yamux::Config;

/// Streams per tunnel connection.
pub const MAX_STREAMS: usize = 256;
/// Total receive window across all streams of one tunnel connection.
pub const MAX_CONNECTION_RECEIVE_WINDOW: usize = 128 * 1024 * 1024;
/// Payload ceiling of one yamux data frame.
pub const SPLIT_SEND_SIZE: usize = 32 * 1024;

/// Gateway side: how many Node-opened MQTT bridges one tunnel may hold.
/// A well-behaved Node has one MQTT client; the headroom covers a reconnect
/// that overlaps its predecessor without letting a buggy Node open streams
/// without bound.
pub const MAX_MQTT_BRIDGES_PER_TUNNEL: usize = 64;
/// Gateway side: how many Node-opened Gateway-HTTP bridges one tunnel may
/// hold. Each tunnel-mode Runtime keeps HTTP callbacks (long-poll / event
/// streams) on its own loopback bridge connections, so 16+ Runtimes on one
/// node need one stream per live callback plus reconnect headroom.
pub const MAX_GATEWAY_HTTP_BRIDGES_PER_TUNNEL: usize = 128;
/// Gateway side: concurrent Gateway-opened in-flight HTTP requests per node
/// — the backpressure valve for a public-facing Gateway (each one is a yamux
/// stream + an HTTP connection).
pub const MAX_HTTP_INFLIGHT_PER_NODE: usize = 32;
/// Gateway side: idle Gateway-opened HTTP connections kept pooled per node.
pub const MAX_HTTP_IDLE_CONNS_PER_NODE: usize = 8;

/// Stream 0 = the control stream.
const CONTROL_STREAMS: usize = 1;

/// yamux asserts this itself (it panics on a violation), so a silent drift
/// here would be a startup crash on a public listener. Checked at compile
/// time, not in a test: the numbers above are constants.
const _: () = assert!(
    MAX_CONNECTION_RECEIVE_WINDOW >= MAX_STREAMS * 256 * 1024,
    "the receive window must leave every stream yamux's 256 KiB credit"
);

/// The per-tunnel stream caps are enforced by the Gateway (bridge caps) and
/// its HTTP pool (in-flight / idle valves); they live here so both crates
/// read one number. A silent drift — raising a cap without raising
/// [`MAX_STREAMS`] — would starve new streams, so it is a compile error.
const _: () = assert!(
    MAX_MQTT_BRIDGES_PER_TUNNEL
        + MAX_GATEWAY_HTTP_BRIDGES_PER_TUNNEL
        + MAX_HTTP_INFLIGHT_PER_NODE
        + MAX_HTTP_IDLE_CONNS_PER_NODE
        + CONTROL_STREAMS
        <= MAX_STREAMS,
    "per-tunnel bridge and HTTP caps must fit in MAX_STREAMS"
);

/// yamux configuration for a node tunnel — used by **both** sides so the
/// numbers above stay one fact instead of two copies that drift.
pub fn yamux_config() -> Config {
    let mut config = Config::default();
    config.set_max_num_streams(MAX_STREAMS);
    config.set_max_connection_receive_window(Some(MAX_CONNECTION_RECEIVE_WINDOW));
    config.set_split_send_size(SPLIT_SEND_SIZE);
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn building_the_config_does_not_panic() {
        let _ = yamux_config();
    }
}
