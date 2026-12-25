//! Session supervision over EGP drivers.

pub mod supervisor;

pub use supervisor::{SessionSupervisor, TurnOutcome, TurnRequest};
