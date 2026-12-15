//! Thin [`ConversationIndexService`] over the late-bound index slot.

use std::sync::{Arc, RwLock};

use crate::middleware::domain::conversation::conversation_index::ConversationIndex;
use crate::service::conversation_index::{
    ConversationIndexRebuild, ConversationIndexService,
};

pub type SharedConversationIndexSlot = Arc<RwLock<Option<Arc<ConversationIndex>>>>;

pub struct RuntimeConversationIndexService {
    index: SharedConversationIndexSlot,
}

impl RuntimeConversationIndexService {
    pub fn new(index: SharedConversationIndexSlot) -> Self {
        Self { index }
    }
}

impl ConversationIndexService for RuntimeConversationIndexService {
    fn rebuild(&self) -> ConversationIndexRebuild {
        let guard = match self.index.read() {
            Ok(guard) => guard,
            Err(_) => return ConversationIndexRebuild::LockFailed,
        };
        match guard.as_ref() {
            Some(index) => {
                index.rebuild();
                ConversationIndexRebuild::Rebuilding
            }
            None => ConversationIndexRebuild::NotInitialized,
        }
    }
}
