//! Group message routing — the judgement that decides who an un-addressed
//! group message is for (ADR-137).
//!
//! A group message that names nobody falls to the group's auto-route switch.
//! With one bot the Gateway delivers straight to it; with two or more it asks
//! a model, once, which of them the sentence is for. The answer is advisory:
//! a target becomes a confirmation card handed to the author, and nothing is
//! delivered until they accept it.
//!
//! Module shape (the same pure / I/O split as `probe`):
//!
//! - [`kernel`] — pure: the prompt, the request body, the parsed verdict.
//!   No I/O, no Gateway state; unit-tested against values only.
//! - [`context`] — assembles the judge's bounded inputs (candidate list +
//!   window) from the session and the user service.
//! - [`service`] — the orchestration: admission, provider chain, one call,
//!   audit, and the card row.

pub mod context;
pub mod kernel;
pub mod service;

pub use context::{EligibleAgent, RouteContext, RouteRequest};
pub use kernel::{JudgeInput, RouteCandidate, Verdict, VerdictError, WindowRow};
pub use service::{GroupRouteState, JudgeResult};
