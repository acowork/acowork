//! Intent module
//!
//! Cross-agent Intent delivery. Since the tech-debt plan (D1/D7) the
//! Gateway owns the only delivery entry: [`delivery::wake_and_deliver`]
//! plus the [`mailbox`] delivery buffer. The pre-ADR-033 `IntentRouter`
//! (gRPC-era dead code, never instantiated) was removed with D7.

pub mod accept;
pub mod chat_client;
pub mod chat_turn;
pub mod delivery;
pub mod eligible_agents;
pub mod gate;
pub mod mailbox;
pub mod policy;
pub mod privacy;
pub mod sweeper;

pub use eligible_agents::{EligibleAgent, eligible_agents};

pub use delivery::{
    DeliveryContext, DeliveryError, DeliveryRequest, GatewayIntentDelivery, IntentDeliveryPlane,
    wake_and_deliver,
};
pub use mailbox::{CloseResult, IntentMailbox, MailboxEntry};
pub use policy::{aware_users_seed, chat_grant};
