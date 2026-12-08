//! HTTP module — Runtime localhost HTTP server (ADR-033 Phase 2).
//!
//! The Runtime starts a localhost-only HTTP server on a random port
//! (`127.0.0.1:0`). The Gateway reverse-proxies large data queries
//! (session lists, message lists, file content) to this
//! server rather than reading Runtime local files directly.
//!
//! See `docs/zh/protocols/mqtt.md` §7.5.

pub mod avatar;
pub mod debug;
pub mod global_search;
pub mod prompts;
pub mod branches;
pub mod rounds;
pub mod search_summary;
pub mod session_control;
pub mod server;
pub mod skills;
pub mod storage;
pub mod uploads;

pub use server::{
    RuntimeHttpServer, RuntimeHttpServerError, SharedAgentCore, SharedConversationIndex,
    SharedDegradation, SharedDispatchSender, SharedMqttClientSlot,
};
