//! Runtime loopback port allocation (ADR-055 §6.4).
//!
//! Generic infrastructure: probe + reserve under one lock, no knowledge
//! of agents, packages or the control plane. Lives in `middleware/common`
//! so the state container and the process business module both depend
//! inward on it instead of the data model importing `process`.

/// Process-local registry of allocated Runtime loopback ports.
///
/// ADR-055 §6.4: the Node allocates a concrete HTTP port per Runtime
/// (rather than `--http-port 0`) so its reverse proxy has a stable
/// `{instance_id} → port` mapping. The original probe-and-return helper
/// released its probe listener immediately, which raced when two
/// `start` commands ran concurrently (e.g. the Desktop booting the
/// system agent and a user agent at once): both probes saw the same
/// free port, both Runtimes were launched with it, the first bind
/// won and the second crashed with "Address already in use"
/// (os error 48) — leaving its HTTP server down, its `http_endpoint`
/// unpublished, and the Gateway reverse-proxy returning 503s.
///
/// `allocate` probes and reserves under one mutex, so within this
/// process two allocations can never collide; cross-process leftovers
/// (orphans, other node instances) are still rejected by the bind
/// probe. Reservations must be released on stop / exit / spawn
/// failure so ports stay reusable.
#[derive(Debug, Default)]
pub struct PortAllocator {
    used: std::sync::Mutex<std::collections::HashSet<u16>>,
}

impl PortAllocator {
    /// Create an empty allocator.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reserve the first port `>= base` that is neither reserved in
    /// this allocator nor bound by any process. The reservation is
    /// held until [`Self::release`] is called.
    pub fn allocate(&self, base: u16) -> u16 {
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        let mut port = base;
        loop {
            if !used.contains(&port) {
                let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
                if std::net::TcpListener::bind(addr).is_ok() {
                    used.insert(port);
                    tracing::info!(port, "Allocated Runtime loopback port");
                    return port;
                }
            }
            tracing::debug!(port, "Port in use or reserved, trying next");
            port += 1;
        }
    }

    /// Release a previously allocated port so it can be re-used by a
    /// later allocation.
    pub fn release(&self, port: u16) {
        self.used
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&port);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_allocator_concurrent_allocations_are_disjoint() {
        // Two allocations from the same base must never collide: the
        // first reservation is held until released (the TOCTOU fix).
        // Dedicated base: sibling PortAllocator tests share the global
        // loopback port namespace and would otherwise race over the
        // same ports (Windows rebind hysteresis amplifies this).
        let alloc = PortAllocator::new();
        let first = alloc.allocate(acowork_core::node::NODE_HTTP_PORT_BASE + 100);
        let second = alloc.allocate(acowork_core::node::NODE_HTTP_PORT_BASE + 100);
        assert_ne!(first, second);
    }

    #[test]
    fn port_allocator_released_port_is_reusable() {
        // Dedicated base (see concurrent_allocations_are_disjoint).
        let alloc = PortAllocator::new();
        let first = alloc.allocate(acowork_core::node::NODE_HTTP_PORT_BASE + 200);
        alloc.release(first);
        let again = alloc.allocate(acowork_core::node::NODE_HTTP_PORT_BASE + 200);
        assert_eq!(again, first);
    }

    #[test]
    fn port_allocator_skips_externally_bound_port() {
        // A port held by another process must be skipped even if it is
        // not reserved in this allocator (cross-process guard).
        let alloc = PortAllocator::new();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let occupied = listener.local_addr().unwrap().port();
        let got = alloc.allocate(occupied);
        assert_ne!(got, occupied);
        alloc.release(got);
    }
}
