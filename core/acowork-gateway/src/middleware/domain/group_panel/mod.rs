//! 群聊多 Bot 协作（主持—参与者，ADR-138).
//!
//! A human `@` that names two or more bots opens a **topic**: the first name is
//! the host, the rest are participants. The host opens, names, and concludes;
//! participants only ever answer the host — the graph is a star with depth 2,
//! which is what makes an unbounded loop impossible without a cap or a timer
//! (ADR-138 D1).
//!
//! Module shape (pure / I/O split):
//!
//! - [`kernel`] — pure: the `@` scan, the topic's state folded out of its rows,
//!   and the next wake. No I/O, no Gateway state; unit-tested against values.
//! - [`context`] — the bounded reads: the roster and the topic's rows
//!   (roster cut shared with [`super::intent::eligible_agents`]).
//! - [`service`] — the orchestration: which deliveries a landed row owes.

pub mod context;
pub mod kernel;
pub mod service;

pub use kernel::{
    Answer, MentionScan, PanelRow, PanelState, RosterEntry, Wake, derive, next_wake, parse_mentions,
};
