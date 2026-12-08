//! Read-side transcript assembly (ADR-129 §十).
//!
//! The only middleware that knows two stores are one story. See [`stream`].

pub mod stream;

pub use stream::{TimelinePage, archived_rows, read_page, turn_spans};