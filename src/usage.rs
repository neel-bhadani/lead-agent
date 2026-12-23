//! Counts every AI call for a builder, and keeps one busy builder from using all of the
//! AI service at once.

use std::sync::Arc;

use chrono::NaiveDateTime;
use tokio::sync::Semaphore;

use crate::llm::{ChatModel, LlmError, Message, Reply, Tool};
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
    async fn reply(
        &self,
        system: &str,
        tools: &[Tool],
        history: &[Message],
    ) -> Result<Reply, LlmError> {
        let _place = self.places.acquire().await;
        // Counted before the call, because a call that fails may cost something too.
        self.store
            .count_ai_call((self.clock)())
            .await
            .map_err(|error| LlmError::Other(error.to_string()))?;
        self.model.reply(system, tools, history).await
    }
}
