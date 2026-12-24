//! Counts every AI call and its tokens for a builder, and keeps one busy builder from using
//! all of the AI service at once.

use std::sync::Arc;

use chrono::NaiveDateTime;
use tokio::sync::Semaphore;

use crate::llm::{AiStatus, Ask, ChatModel, LlmError, Reply};
use crate::sqlite::SqliteStore;

/// More calls than this wait for their turn, behind the same builder's other calls.
const CALLS_AT_ONCE: usize = 5;

/// An AI model for one builder. The agent doesn't notice the difference.
#[derive(Clone)]
pub struct Counted<M> {
    model: M,
    store: SqliteStore,
    clock: fn() -> NaiveDateTime,
    places: Arc<Semaphore>,
}

impl<M> Counted<M> {
    pub fn new(model: M, store: SqliteStore, clock: fn() -> NaiveDateTime) -> Self {
        Self {
            model,
            store,
            clock,
            places: Arc::new(Semaphore::new(CALLS_AT_ONCE)),
        }
    }
}

impl<M: ChatModel> ChatModel for Counted<M> {
    async fn reply(&self, ask: &Ask<'_>) -> Result<Reply, LlmError> {
        // Waiting for a turn is a part of the time that the buyer waits.
        let turn = tokio::time::timeout_at(ask.deadline.into(), self.places.acquire());
        let _place = turn.await.map_err(|_| LlmError::Timeout)?;
        // Counted before the call, because a call that fails may cost something too.
        self.store
            .count_ai_call((self.clock)())
            .await
            .map_err(|error| LlmError::Other(error.to_string()))?;
        let result = self.model.reply(ask).await;
        if let Ok(Reply { spent, .. }) | Err(LlmError::NoReply { spent, .. }) = &result {
            // The buyer still gets the reply if only counting it failed.
            let counted = self.store.count_ai_tokens((self.clock)(), spent).await;
            if let Err(error) = counted {
                eprintln!("Could not count the AI's tokens. {error}");
            }
        }
        result
    }

    fn status(&self) -> AiStatus {
        self.model.status()
    }
}
