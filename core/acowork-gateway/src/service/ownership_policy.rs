//! Ownership policy service (ADR-133 / G-002 / ADR-087).
//!
//! One trait owns the four Gateway policy tables — `node_owners`,
//! `agent_owners`, `pending_installs`, `enrollment_tokens` — so HTTP
//! adapters stop locking those blackboards directly. MQTT enroll keeps
//! its own [`SharedOwnershipStore`] / token Arcs; boot wires the **same**
//! Arcs behind this service (no duplicate stores).
//!
//! Pure decision helpers (`can_manage`, `can_view`, …) stay as free
//! functions in [`crate::startup::ownership`].

use std::sync::Arc;
use std::time::Duration;

use crate::adapter::mqtt::SharedEnrollmentTokenStore;
use crate::startup::ownership::{self, OwnerRecord, SharedOwnershipStore, SharedPendingInstalls};

/// Build the production policy service around the shared stores MQTT also holds.
pub fn new_ownership_policy(
    node_owners: SharedOwnershipStore,
    agent_owners: SharedOwnershipStore,
    pending_installs: SharedPendingInstalls,
    enrollment_tokens: SharedEnrollmentTokenStore,
) -> Arc<dyn OwnershipPolicyService> {
    Arc::new(GatewayOwnershipPolicy {
        node_owners,
        agent_owners,
        pending_installs,
        enrollment_tokens,
    })
}

/// Build a policy service from a data directory (tests / fixtures).
pub fn new_ownership_policy_in(data_dir: &std::path::Path) -> Arc<dyn OwnershipPolicyService> {
    new_ownership_policy(
        ownership::new_shared_node_owners(data_dir),
        ownership::new_shared_agent_owners(data_dir),
        ownership::new_shared_pending_installs(),
        crate::adapter::mqtt::new_shared_enrollment_store(data_dir),
    )
}

/// ADR-087 ownership + enrollment surface used by HTTP adapters.
pub trait OwnershipPolicyService: Send + Sync {
    /// Node ownership row, if any.
    fn get_node(&self, id: &str) -> Option<OwnerRecord>;

    /// Agent-instance ownership row, if any.
    fn get_agent(&self, id: &str) -> Option<OwnerRecord>;

    /// Insert/replace a node row (tests / explicit writes).
    fn put_node(&self, id: &str, record: OwnerRecord);

    /// Insert/replace an agent row (tests / explicit writes).
    fn put_agent(&self, id: &str, record: OwnerRecord);

    /// Insert a node row only when absent (enroll-style binding).
    fn put_node_if_absent(&self, id: &str, record: OwnerRecord);

    /// Insert an agent row only when absent (clone / ensure commit).
    fn put_agent_if_absent(&self, id: &str, record: OwnerRecord);

    /// Upsert a node row, creating an ownerless default when missing.
    fn upsert_node(&self, id: &str, f: Box<dyn FnOnce(&mut OwnerRecord) + Send>);

    /// Upsert an agent row, creating an ownerless default when missing.
    fn upsert_agent(&self, id: &str, f: Box<dyn FnOnce(&mut OwnerRecord) + Send>);

    /// Stage a pending install (committed by MQTT on inventory land).
    fn stage_pending_install(&self, instance_id: &str, record: OwnerRecord);

    /// Drop an agent ownership row (uninstall).
    fn remove_agent(&self, id: &str);

    /// Drop a node ownership row (node teardown).
    fn remove_node(&self, id: &str);

    /// Mint a one-time enrollment token bound to `owner_user_id`, redeemable
    /// by any node.
    fn mint_enrollment_token(&self, ttl: Duration, owner_user_id: Option<String>) -> String;

    /// Mint a one-time enrollment token that may only enroll `node_id` (the
    /// pairing flow mints one for the exact node the phone scanned). A
    /// separate method rather than a third parameter: two adjacent
    /// `Option<String>` arguments can be swapped silently.
    fn mint_bound_enrollment_token(
        &self,
        ttl: Duration,
        owner_user_id: Option<String>,
        node_id: &str,
    ) -> String;

    /// Claim an ownerless node. `Err(())` when the row already has an owner.
    #[allow(clippy::result_unit_err)] // the only failure is "already owned" — a bool in Result clothing
    fn claim_node(&self, id: &str, owner: String) -> Result<(), ()>;

    /// Claim an ownerless agent. `Err(())` when the row already has an owner.
    #[allow(clippy::result_unit_err)] // same as claim_node
    fn claim_agent(&self, id: &str, owner: String) -> Result<(), ()>;

    /// Update an existing agent row (no insert). Returns `false` when unknown.
    fn update_agent(&self, id: &str, f: Box<dyn FnOnce(&mut OwnerRecord) + Send>) -> bool;

    /// Shared node-owners Arc (MQTT / autostart / backfill / tests).
    fn node_owners(&self) -> SharedOwnershipStore;

    /// Shared agent-owners Arc (MQTT / autostart / backfill / tests).
    fn agent_owners(&self) -> SharedOwnershipStore;

    /// Shared pending-installs Arc (MQTT commit / drop).
    fn pending_installs(&self) -> SharedPendingInstalls;

    /// Shared enrollment-token Arc (MQTT enroll consume).
    fn enrollment_tokens(&self) -> SharedEnrollmentTokenStore;
}

/// Production [`OwnershipPolicyService`] — same Arcs MQTT dispatch holds.
struct GatewayOwnershipPolicy {
    node_owners: SharedOwnershipStore,
    agent_owners: SharedOwnershipStore,
    pending_installs: SharedPendingInstalls,
    enrollment_tokens: SharedEnrollmentTokenStore,
}

impl OwnershipPolicyService for GatewayOwnershipPolicy {
    fn get_node(&self, id: &str) -> Option<OwnerRecord> {
        ownership::lock(&self.node_owners).get(id).cloned()
    }

    fn get_agent(&self, id: &str) -> Option<OwnerRecord> {
        ownership::lock(&self.agent_owners).get(id).cloned()
    }

    fn put_node(&self, id: &str, record: OwnerRecord) {
        ownership::lock(&self.node_owners).put(id, record);
    }

    fn put_agent(&self, id: &str, record: OwnerRecord) {
        ownership::lock(&self.agent_owners).put(id, record);
    }

    fn put_node_if_absent(&self, id: &str, record: OwnerRecord) {
        ownership::lock(&self.node_owners).put_if_absent(id, record);
    }

    fn put_agent_if_absent(&self, id: &str, record: OwnerRecord) {
        ownership::lock(&self.agent_owners).put_if_absent(id, record);
    }

    fn upsert_node(&self, id: &str, f: Box<dyn FnOnce(&mut OwnerRecord) + Send>) {
        ownership::lock(&self.node_owners).upsert_with(id, || OwnerRecord::new(None), f);
    }

    fn upsert_agent(&self, id: &str, f: Box<dyn FnOnce(&mut OwnerRecord) + Send>) {
        ownership::lock(&self.agent_owners).upsert_with(id, || OwnerRecord::new(None), f);
    }

    fn stage_pending_install(&self, instance_id: &str, record: OwnerRecord) {
        ownership::register_pending(&self.pending_installs, instance_id, record);
    }

    fn remove_agent(&self, id: &str) {
        ownership::lock(&self.agent_owners).remove(id);
    }

    fn remove_node(&self, id: &str) {
        ownership::lock(&self.node_owners).remove(id);
    }

    fn mint_enrollment_token(&self, ttl: Duration, owner_user_id: Option<String>) -> String {
        self.enrollment_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .create_token(ttl, owner_user_id)
    }

    fn mint_bound_enrollment_token(
        &self,
        ttl: Duration,
        owner_user_id: Option<String>,
        node_id: &str,
    ) -> String {
        self.enrollment_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .create_bound_token(ttl, owner_user_id, node_id)
    }

    fn claim_node(&self, id: &str, owner: String) -> Result<(), ()> {
        let mut store = ownership::lock(&self.node_owners);
        if store
            .get(id)
            .and_then(|r| r.owner_user_id.as_ref())
            .is_some()
        {
            return Err(());
        }
        store.upsert_with(
            id,
            || OwnerRecord::new(Some(owner.clone())),
            |rec| {
                if rec.owner_user_id.is_none() {
                    rec.owner_user_id = Some(owner.clone());
                }
            },
        );
        Ok(())
    }

    fn claim_agent(&self, id: &str, owner: String) -> Result<(), ()> {
        let mut store = ownership::lock(&self.agent_owners);
        if store
            .get(id)
            .and_then(|r| r.owner_user_id.as_ref())
            .is_some()
        {
            return Err(());
        }
        store.upsert_with(
            id,
            || OwnerRecord::new(Some(owner.clone())),
            |rec| {
                if rec.owner_user_id.is_none() {
                    rec.owner_user_id = Some(owner.clone());
                }
            },
        );
        Ok(())
    }

    fn update_agent(&self, id: &str, f: Box<dyn FnOnce(&mut OwnerRecord) + Send>) -> bool {
        ownership::lock(&self.agent_owners).update(id, f)
    }

    fn node_owners(&self) -> SharedOwnershipStore {
        self.node_owners.clone()
    }

    fn agent_owners(&self) -> SharedOwnershipStore {
        self.agent_owners.clone()
    }

    fn pending_installs(&self) -> SharedPendingInstalls {
        self.pending_installs.clone()
    }

    fn enrollment_tokens(&self) -> SharedEnrollmentTokenStore {
        self.enrollment_tokens.clone()
    }
}
