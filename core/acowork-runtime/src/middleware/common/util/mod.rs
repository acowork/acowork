//! Cross-cutting utilities.
//!
//! Pure helpers that do not belong to any business subdomain, reused from
//! several call sites:
//!
//! - [`text`] — character-safe string preview / truncation (replaces ad-hoc
//!   `&s[..bytes]` slices that panic on multi-byte UTF-8 boundaries)
//! - [`image_raster`] — shared raster pipeline for model-bound images
//!   (sniff / clamp / downsample / deterministic re-encode). Used by the
//!   `image_read` tool and the attachment pipeline.
//! - [`http_body`] — HTTP body size helpers shared by adapters

pub mod http_body;
pub mod image_raster;
pub mod text;
