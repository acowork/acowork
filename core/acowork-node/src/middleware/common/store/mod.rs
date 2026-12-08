//! Persistence middleware: the only place node-local files are read and
//! written on behalf of the data model. Depends on `model` only.

pub mod identity;
pub mod layout;
pub mod snapshot;
pub mod lsp_registry;
