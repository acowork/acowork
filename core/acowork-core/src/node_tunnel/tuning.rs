//! yamux tuning for the node reverse tunnel (ADR-134 §7 P3).
//!
//! Both ends must agree on the shape of the connection, and both ends must be
//! bounded: the Gateway's `/node-tunnel` sits outside the bearer gate, so an
//! unbounded receive window is a memory-exhaustion lever for any peer that
//! can reach the port.
//!
//! | knob | yamux default | here | why |
//! |---|---|---|---|
//! | `max_num_streams` | 512 | **128** | The Gateway caps concurrency itself (32 in-flight HTTP + 8 MQTT bridges + control ≈ 41); 512 streams × the 256 KiB credit floor is 128 MiB of window per tunnel for no gain. |
//! | `max_connection_receive_window` | 1 GiB | **64 MiB** | Must be ≥ 256 KiB × `max_num_streams` (32 MiB); 64 MiB leaves room for autotuning while bounding one tunnel's buffered bytes — and with [`crate::node_tunnel::tuning::MAX_STREAMS`] the per-tunnel ceiling is a number an operator can multiply. |
//! | `split_send_size` | 16 KiB | **32 KiB** | Halves the frame count on a large workspace upload. Not larger: yamux drives every stream through one task, so one frame is the head-of-line delay for the others (32 KiB at 10 MB/s ≈ 3 ms). |

use yamux::Config;

/// Streams per tunnel connection.
pub const MAX_STREAMS: usize = 128;
/// Total receive window across all streams of one tunnel connection.
pub const MAX_CONNECTION_RECEIVE_WINDOW: usize = 64 * 1024 * 1024;
/// Payload ceiling of one yamux data frame.
pub const SPLIT_SEND_SIZE: usize = 32 * 1024;

/// yamux asserts this itself (it panics on a violation), so a silent drift
/// here would be a startup crash on a public listener. Checked at compile
/// time, not in a test: the numbers above are constants.
const _: () = assert!(
    MAX_CONNECTION_RECEIVE_WINDOW >= MAX_STREAMS * 256 * 1024,
    "the receive window must leave every stream yamux's 256 KiB credit"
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
