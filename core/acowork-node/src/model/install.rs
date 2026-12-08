//! The node-local install table — the data model behind "which agent
//! instances are installed on this node" (ADR-055 §6.5, ADR-073).
//!
//! This is a data model, not a business module: it owns the map and the
//! invariants that go with it, and nothing else. It does not touch the
//! filesystem, does not publish inventory and does not know what an
//! install *does* — `package/` scans the packages directory and feeds the
//! entries in, `control/` publishes them.
//!
//! ADR-073: the key is the **instance identity**, never the package id.
//! Two instances of one package share `agent_id` and MUST both be
//! addressable, so the key is taken from [`InstalledAgent::instance_id`]
//! by [`InstallTable::insert`] rather than supplied by the caller — a
//! caller cannot desynchronise the key from the entry it stores.

use std::collections::HashMap;
use std::collections::hash_map::Values;

use crate::model::agent::InstalledAgent;

/// Installed instances, keyed by `instance_id`.
#[derive(Debug, Clone, Default)]
pub struct InstallTable {
    entries: HashMap<String, InstalledAgent>,
}

impl InstallTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of installed instances (not packages — ADR-073).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, instance_id: &str) -> bool {
        self.entries.contains_key(instance_id)
    }

    pub fn get(&self, instance_id: &str) -> Option<&InstalledAgent> {
        self.entries.get(instance_id)
    }

    pub fn get_mut(&mut self, instance_id: &str) -> Option<&mut InstalledAgent> {
        self.entries.get_mut(instance_id)
    }

    /// Store an entry under its own `instance_id`, replacing any previous
    /// entry for that instance (an upgrade re-publishes the same key).
    pub fn insert(&mut self, info: InstalledAgent) {
        self.entries.insert(info.instance_id.clone(), info);
    }

    pub fn remove(&mut self, instance_id: &str) -> Option<InstalledAgent> {
        self.entries.remove(instance_id)
    }

    /// Every installed entry, in unspecified order.
    pub fn values(&self) -> Values<'_, String, InstalledAgent> {
        self.entries.values()
    }

    /// A detached copy of the inventory — what a caller holds across an
    /// `.await` instead of holding the state lock.
    pub fn to_vec(&self) -> Vec<InstalledAgent> {
        self.entries.values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed(agent_id: &str, instance_id: &str) -> InstalledAgent {
        let manifest = acowork_core::AgentManifest::from_toml(&format!(
            r#"
            agent_id = "{agent_id}"
            version = "1.0.0"
            name = "Test Agent"
            description = "Test"
            author = "test"
            runtime_version = "0.1.0"
            [llm]
            provider = "openai"
            model = "gpt-4"
            "#
        ))
        .unwrap();
        InstalledAgent {
            instance_id: instance_id.to_string(),
            agent_id: agent_id.to_string(),
            version: "1.0.0".to_string(),
            name: "Test Agent".to_string(),
            install_path: format!("/tmp/{instance_id}"),
            manifest,
        }
    }

    /// ADR-073 regression guard: two instances of one package are a legal
    /// state and must both survive in the table.
    #[test]
    fn two_instances_of_one_package_coexist() {
        let mut table = InstallTable::new();
        table.insert(installed("com.test", "inst-com.test.a"));
        table.insert(installed("com.test", "inst-com.test.b"));

        assert_eq!(table.len(), 2);
        assert!(table.contains("inst-com.test.a"));
        assert!(table.contains("inst-com.test.b"));
        assert!(!table.contains("com.test"), "the package id is not a key");
    }

    /// The key comes from the entry, so a re-insert of the same instance
    /// replaces it instead of accumulating a second row.
    #[test]
    fn insert_is_keyed_by_the_entry_instance_id() {
        let mut table = InstallTable::new();
        table.insert(installed("com.test", "inst-com.test.a"));
        let mut upgraded = installed("com.test", "inst-com.test.a");
        upgraded.version = "2.0.0".to_string();
        table.insert(upgraded);

        assert_eq!(table.len(), 1);
        assert_eq!(table.get("inst-com.test.a").unwrap().version, "2.0.0");
    }

    #[test]
    fn remove_returns_the_entry_and_forgets_the_key() {
        let mut table = InstallTable::new();
        table.insert(installed("com.test", "inst-com.test.a"));

        assert_eq!(
            table.remove("inst-com.test.a").unwrap().agent_id,
            "com.test"
        );
        assert!(table.is_empty());
        assert!(table.remove("inst-com.test.a").is_none());
        assert!(table.get("inst-com.test.a").is_none());
    }

    #[test]
    fn get_mut_edits_the_stored_entry_in_place() {
        let mut table = InstallTable::new();
        table.insert(installed("com.test", "inst-com.test.a"));
        table.get_mut("inst-com.test.a").unwrap().name = "Renamed".to_string();
        assert_eq!(table.get("inst-com.test.a").unwrap().name, "Renamed");
        assert!(table.get_mut("absent").is_none());
    }

    #[test]
    fn to_vec_is_a_detached_copy_of_the_inventory() {
        let mut table = InstallTable::new();
        table.insert(installed("com.test", "inst-com.test.a"));
        let copy = table.to_vec();
        table.remove("inst-com.test.a");
        assert_eq!(copy.len(), 1);
        assert!(table.is_empty());
    }
}
