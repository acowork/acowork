//! Conversation-index rebuild (`POST` rebuild handler).
//!
//! The index lives in a late-bound slot. This trait reports whether a rebuild
//! was started, or that the slot is still empty.

#[derive(Debug)]
pub enum ConversationIndexRebuild {
    NotInitialized,
    Rebuilding,
    LockFailed,
}

pub trait ConversationIndexService: Send + Sync {
    fn rebuild(&self) -> ConversationIndexRebuild;
}
