//! Business-agnostic middleware shared by every node capability.

pub mod auth;
pub mod install_gate;
pub mod install_script;
pub mod inventory;
pub mod mqtt_client;
pub mod package_download;
pub mod path_guard;
pub mod process_ops;
pub mod relay_http;
pub mod request_dedup;
pub mod mqtt_dispatcher;
pub mod port_allocator;
pub mod relay_seams;
pub mod runtime_directory;
pub mod runtime_storage;
pub mod store;
