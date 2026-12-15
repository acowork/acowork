//! Chat capability module — chat-surface service impls.
//!
//! Attachments (ADR-046), per-chat token/cost usage, and the standalone
//! (agent-less) chat path. These are the service impls behind the chat
//! panel; conversation persistence itself stays in
//! [`crate::middleware::domain::conversation`].

pub mod attachment_impl;
pub mod chat_usage_impl;
pub mod standalone_chat_impl;
