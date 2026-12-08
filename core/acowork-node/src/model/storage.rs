//! The node's storage taxonomy (ADR-123) — which rows the node reports
//! and what each row means.
//!
//! Pure data: the category ids are the wire contract shared with the
//! Gateway's cache card, and the report row order is part of that
//! contract. Measuring bytes and deleting files are somebody else's job.
//!
//! The LSP asset directory is deliberately absent: it holds install
//! *scripts* (a few KB each), while the tools they install live in the
//! global npm/rustup caches outside any directory this node owns.

use acowork_core::storage::{StorageItem, StorageKind, StorageReport};

/// One row of the node's storage report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageCategory {
    /// `{home}/logs` + `{home}/runtime-logs` (stdout capture).
    NodeLogs,
    /// `{home}/packages` — installed agent packages.
    Packages,
    /// Σ each hosted Runtime's `uploads` row.
    RuntimeUploads,
    /// Σ each hosted Runtime's `logs` row.
    RuntimeLogs,
    /// Σ each hosted Runtime's `data` row.
    RuntimeData,
}

impl StorageCategory {
    /// Every category, in report order.
    pub const ALL: [StorageCategory; 5] = [
        Self::NodeLogs,
        Self::Packages,
        Self::RuntimeUploads,
        Self::RuntimeLogs,
        Self::RuntimeData,
    ];

    /// The wire id, or `None` for an id this node does not report.
    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.id() == id)
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::NodeLogs => "node-logs",
            Self::Packages => "packages",
            Self::RuntimeUploads => "runtime-uploads",
            Self::RuntimeLogs => "runtime-logs",
            Self::RuntimeData => "runtime-data",
        }
    }

    pub fn kind(self) -> StorageKind {
        match self {
            Self::NodeLogs | Self::RuntimeUploads | Self::RuntimeLogs => StorageKind::Cache,
            Self::Packages | Self::RuntimeData => StorageKind::Data,
        }
    }

    /// Cache is cleanable, data is not (ADR-123 §1.3).
    pub fn cleanable(self) -> bool {
        matches!(self.kind(), StorageKind::Cache)
    }

    /// The id to forward to a Runtime, or `None` for a node-local row.
    /// Forwarded verbatim: the Runtime decides what its own TTL collects.
    pub fn runtime_id(self) -> Option<&'static str> {
        match self {
            Self::RuntimeUploads => Some("uploads"),
            Self::RuntimeLogs => Some("logs"),
            _ => None,
        }
    }
}

/// The measured bytes behind one report, before it becomes a wire DTO.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NodeStorageRows {
    pub node_logs: u64,
    pub packages: u64,
    pub runtime_uploads: u64,
    pub runtime_logs: u64,
    pub runtime_data: u64,
}

impl NodeStorageRows {
    pub fn bytes_of(&self, category: StorageCategory) -> u64 {
        match category {
            StorageCategory::NodeLogs => self.node_logs,
            StorageCategory::Packages => self.packages,
            StorageCategory::RuntimeUploads => self.runtime_uploads,
            StorageCategory::RuntimeLogs => self.runtime_logs,
            StorageCategory::RuntimeData => self.runtime_data,
        }
    }

    /// The per-node summary the card renders — never a per-agent
    /// breakdown (ADR-123 §6 Q4: that would expose one agent's workspace
    /// size to whatever surface renders the card).
    pub fn to_report(&self) -> StorageReport {
        StorageReport {
            items: StorageCategory::ALL
                .into_iter()
                .map(|category| StorageItem {
                    id: category.id().to_string(),
                    kind: category.kind(),
                    bytes: self.bytes_of(category),
                    cleanable: category.cleanable(),
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The row order and ids are the wire contract with the Gateway card.
    #[test]
    fn report_rows_keep_the_contract_order_and_flags() {
        let rows = NodeStorageRows {
            node_logs: 1,
            packages: 2,
            runtime_uploads: 3,
            runtime_logs: 4,
            runtime_data: 5,
        };
        let report = rows.to_report();
        let ids: Vec<&str> = report.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "node-logs",
                "packages",
                "runtime-uploads",
                "runtime-logs",
                "runtime-data"
            ]
        );
        let bytes: Vec<u64> = report.items.iter().map(|i| i.bytes).collect();
        assert_eq!(bytes, vec![1, 2, 3, 4, 5]);
        let cleanable: Vec<bool> = report.items.iter().map(|i| i.cleanable).collect();
        assert_eq!(cleanable, vec![true, false, true, true, false]);
    }

    #[test]
    fn only_runtime_rows_carry_a_forwarded_id() {
        assert_eq!(StorageCategory::RuntimeUploads.runtime_id(), Some("uploads"));
        assert_eq!(StorageCategory::RuntimeLogs.runtime_id(), Some("logs"));
        assert_eq!(StorageCategory::NodeLogs.runtime_id(), None);
        assert_eq!(StorageCategory::RuntimeData.runtime_id(), None);
        assert_eq!(StorageCategory::Packages.runtime_id(), None);
    }

    #[test]
    fn parse_accepts_exactly_the_reported_ids() {
        for category in StorageCategory::ALL {
            assert_eq!(StorageCategory::parse(category.id()), Some(category));
        }
        assert_eq!(StorageCategory::parse("uploads"), None);
        assert_eq!(StorageCategory::parse(""), None);
    }

    #[test]
    fn data_rows_are_never_cleanable() {
        assert!(!StorageCategory::Packages.cleanable());
        assert!(!StorageCategory::RuntimeData.cleanable());
        assert!(StorageCategory::NodeLogs.cleanable());
    }
}
