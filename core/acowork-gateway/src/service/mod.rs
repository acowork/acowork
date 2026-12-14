//! Service traits + DTOs + errors (ADR-133).
//!
//! Adapters depend on this layer; domain modules implement it. Traits are
//! added as S2 clears adapter bypasses — see gateway-layering-debt G-001.

// Intentionally sparse at S1/S3 path landing. New capabilities land here
// before adapters call them.
