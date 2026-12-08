//! acowork-runtime — Agent Runtime library
//!
//! Unified execution engine for .bot packages.

pub mod agent;
pub mod agent_config;
pub mod branch;
pub mod cancellation;
pub mod cli;
pub mod config;
pub mod conversation;
pub mod conversation_index;
pub mod debug;
pub mod embedding;
pub mod episode_distill;
pub mod error;
pub mod http;
pub mod instance_change;
pub mod mcp_ensure;
pub mod mcp_notify;
pub mod mcp_retry;
pub mod mcp_status;
/// Authorship views over history — reusable middleware between the data
/// model ([`acowork_core::message_origin`]) and every consumer.
pub(crate) mod message_view;
pub mod mqtt;
pub mod package;
pub mod platform;
pub mod prompt;
pub mod providers;
pub mod rounds;
pub mod runtime_signal;
pub mod search;
pub mod security;
pub mod skills;
pub mod startup;
pub mod token;
pub mod tools;
pub mod transcript;
pub mod usecases;
pub mod util;
pub mod workspace;
