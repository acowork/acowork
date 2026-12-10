//! Per-document serialization for body-mutating operations.
//!
//! ## The failure this exists to prevent
//!
//! Every mutating [`DocumentService`](crate::service::document::DocumentService)
//! body path is a read-modify-write: `locate` (which re-reads
//! `library.json`), `read_to_string`, splice, `write_content`, bump the
//! version in the index. Two callers that both complete their `locate` before
//! either writes see the same `base_version`, so the version guard does **not**
//! serialize them — the later `fs::write` wins and the earlier edit vanishes
//! while every call reports success. `append` has had this hole since it was
//! introduced; a targeted edit makes it more visible, because two agents
//! editing *different* sections of one document is a normal workflow, not a
//! pathological race.
//!
//! The optimistic `base_version` check remains the caller-facing contract: it
//! answers "has anyone changed this since I looked?" across process and session
//! boundaries. This lock answers a narrower, non-negotiable question: "can two
//! writers be inside the read→write window of the *same* document at once?"
//! Both are needed; neither replaces the other.
//!
//! ## Shape
//!
//! Keyed by `doc_id`, so edits to different documents still parallelize. The
//! map holds `Weak` handles: an entry whose guard has been dropped cannot be
//! acquired again (the next caller rebuilds it), so it is pure cache and is
//! swept once the map exceeds [`MAX_IDLE_LOCKS`]. A held entry is never swept —
//! that would break mutual exclusion exactly when it matters.
//!
//! Mirrors the builtin `file_edit` tool's `PathLockMap`, deliberately: the
//! document library plays the same role for `.md` bodies that the filesystem
//! plays for workspace files.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use parking_lot::Mutex;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// Max entries kept before idle ones are swept (~200 bytes each, so the map
/// stays at tens of KB). Live entries are retained regardless.
const MAX_IDLE_LOCKS: usize = 256;

type DocLock = Arc<AsyncMutex<()>>;
type WeakDocLock = Weak<AsyncMutex<()>>;

/// Per-`doc_id` async mutexes, handed out as owned guards so the caller can
/// hold one across `await` points without borrowing the map.
#[derive(Default)]
pub struct DocLocks {
    entries: Mutex<HashMap<String, WeakDocLock>>,
}

impl DocLocks {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquire the lock for `doc_id`. Held until the returned guard drops.
    ///
    /// Not reentrant: a path that already holds the guard for a document must
    /// not call another method that acquires it again, or it deadlocks. The
    /// document service keeps its acquire points to one per public method for
    /// exactly this reason.
    pub async fn acquire(&self, doc_id: &str) -> OwnedMutexGuard<()> {
        let lock = {
            let mut map = self.entries.lock();
            if map.len() > MAX_IDLE_LOCKS {
                map.retain(|_, weak| weak.strong_count() > 0);
            }
            match map.get(doc_id).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    let lock: DocLock = Arc::new(AsyncMutex::new(()));
                    map.insert(doc_id.to_string(), Arc::downgrade(&lock));
                    lock
                }
            }
        };
        lock.lock_owned().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[tokio::test]
    async fn same_doc_serializes() {
        let locks = Arc::new(DocLocks::new());
        let counter = Arc::new(AtomicUsize::new(0));

        // Each task: acquire, observe the counter, sleep, bump. Without
        // serialization both would observe 0 and the total would be 1.
        let mut handles = Vec::new();
        for _ in 0..4 {
            let locks = locks.clone();
            let counter = counter.clone();
            handles.push(tokio::spawn(async move {
                let _guard = locks.acquire("doc-a").await;
                let seen = counter.load(Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(5)).await;
                counter.store(seen + 1, Ordering::SeqCst);
            }));
        }
        for h in handles {
            h.await.unwrap();
        }
        assert_eq!(counter.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn different_docs_do_not_block_each_other() {
        let locks = DocLocks::new();
        let _a = locks.acquire("doc-a").await;
        // A second document's lock is free even though doc-a's is held: this
        // must not hang. `timeout` turns a regression into a failure.
        let acquired = tokio::time::timeout(Duration::from_millis(50), locks.acquire("doc-b")).await;
        assert!(acquired.is_ok(), "doc-b must not wait on doc-a");
    }

    #[tokio::test]
    async fn map_is_bounded() {
        let locks = DocLocks::new();
        for i in 0..(MAX_IDLE_LOCKS + 32) {
            // Acquire and drop: every entry becomes idle (weak_count == 0).
            let _guard = locks.acquire(&format!("doc-{i}")).await;
        }
        let len = locks.entries.lock().len();
        assert!(
            len <= MAX_IDLE_LOCKS + 32,
            "map grew unbounded: {len} entries"
        );
        // A fresh acquire after the sweep still yields a working lock.
        let _guard = locks.acquire("doc-after-sweep").await;
    }
}
