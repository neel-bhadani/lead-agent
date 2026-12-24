//! Handles buyer messages for any channel. The web page uses it now and WhatsApp
//! can use it later, so nothing here knows about HTTP, cookies or HTML.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::NaiveDateTime;

use crate::agent::{Agent, AgentError, AgentReply};
use crate::llm::ChatModel;
use crate::store::{ChatMessage, LeadStore, SettingsStore, StoreError};
use crate::tools::Toolbox;

pub const MAX_MESSAGE_CHARS: usize = 1000;
const MAX_CLIENT_ID_CHARS: usize = 200;
const MAX_MESSAGES_PER_MINUTE: usize = 10;
const MINUTE: Duration = Duration::from_secs(60);
/// Only a safety net: the AI has its own, shorter limit (TIME_FOR_A_REPLY in src/llm.rs).
const REPLY_TIMEOUT: Duration = Duration::from_secs(45);
/// How many earlier messages a buyer sees when they open the chat again.
const MESSAGES_TO_SHOW: u32 = 50;

/// Why a message got no reply. The text is shown to buyers, so it never has
/// technical details; those are printed in the terminal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChatError {
    Empty,
    TooLong,
    BadMessageId,
    TooFast,
    StillReplying,
    Unavailable,
}

impl fmt::Display for ChatError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "Please type a message first."),
            Self::TooLong => write!(
                f,
                "That message is too long. Please keep it under {MAX_MESSAGE_CHARS} characters."
            ),
            Self::BadMessageId => write!(f, "Something went wrong. Please reload the page."),
            Self::TooFast => write!(
                f,
                "You're sending messages very quickly. Please wait a minute and try again."
            ),
            Self::StillReplying => write!(
                f,
                "I'm still answering your last message. Please wait a moment."
            ),
            Self::Unavailable => write!(
                f,
                "Sorry, I can't answer right now. Please try again in a few minutes."
            ),
        }
    }
}

/// Remembers when things happened, to allow only so many per minute.
#[derive(Default)]
pub struct RecentTimes(VecDeque<Instant>);

impl RecentTimes {
    /// Counts this attempt and returns true, or returns false if the limit is reached.
    pub fn allow(&mut self, limit: usize, now: Instant) -> bool {
        self.allow_in(MINUTE, limit, now)
    }

    /// The same for another length of time.
    pub fn allow_in(&mut self, window: Duration, limit: usize, now: Instant) -> bool {
        self.forget_old(window, now);
        if self.0.len() >= limit {
            return false;
        }
        self.0.push_back(now);
        true
    }

    /// If something happened within the window.
    pub fn is_used(&mut self, window: Duration, now: Instant) -> bool {
        self.forget_old(window, now);
        !self.0.is_empty()
    }

    fn forget_old(&mut self, window: Duration, now: Instant) {
        while self
            .0
            .front()
            .is_some_and(|time| now.duration_since(*time) >= window)
        {
            self.0.pop_front();
        }
    }
}

#[derive(Default)]
struct Activity {
    replying: bool,
    sent: RecentTimes,
}

type Activities = Arc<Mutex<HashMap<u32, Activity>>>;

/// Held while a lead's message is being answered. Rust calls `drop` on it
/// automatically when the work ends, even after an error, like `finally` in PHP.
struct ReplyingGuard {
    activities: Activities,
    lead_id: u32,
}

impl Drop for ReplyingGuard {
    fn drop(&mut self) {
        if let Some(activity) = lock(&self.activities).get_mut(&self.lead_id) {
            activity.replying = false;
        }
    }
}

/// Opens a Mutex: a box that only one task can look inside at a time.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // An error here means another task crashed while holding it. Our data is
    // simple counters, so it is safe to carry on.
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

pub struct ChatService<M, S> {
    model: M,
    pub store: S,
    pub clock: fn() -> NaiveDateTime,
    activities: Activities,
}

impl<M, S> ChatService<M, S>
where
    M: ChatModel + Clone + 'static,
    S: LeadStore + SettingsStore + Clone + 'static,
{
    pub fn new(model: M, store: S, clock: fn() -> NaiveDateTime) -> Self {
        Self {
            model,
            store,
            clock,
            activities: Activities::default(),
        }
    }

    /// Answers one message. The channel decides which lead it came from.
    /// Sending the same `client_id` again is a retry, not a new message.
    pub async fn send(
        &self,
        lead_id: u32,
        text: &str,
        client_id: &str,
    ) -> Result<AgentReply, ChatError> {
        let text = text.trim().to_string();
        if text.is_empty() {
            return Err(ChatError::Empty);
        }
        if text.chars().count() > MAX_MESSAGE_CHARS {
            return Err(ChatError::TooLong);
        }
        if client_id.is_empty() || client_id.chars().count() > MAX_CLIENT_ID_CHARS {
            return Err(ChatError::BadMessageId);
        }
        let client_id = client_id.to_string();
        let guard = self.start_replying(lead_id, Instant::now())?;

        let model = self.model.clone();
        let toolbox = Toolbox {
            store: self.store.clone(),
            lead_id,
        };
        let clock = self.clock;

        // A separate task, so the reply is still saved if the buyer closes the page.
        let task = tokio::spawn(async move {
            let _guard = guard;
            tokio::time::timeout(
                REPLY_TIMEOUT,
                answer(model, toolbox, clock, &text, &client_id),
            )
            .await
        });

        match task.await {
            Ok(Ok(Ok(reply))) => Ok(reply),
            Ok(Ok(Err(error))) => {
                eprintln!("Lead {lead_id} got no reply. {}", error.for_log());
                Err(ChatError::Unavailable)
            }
            Ok(Err(_)) => {
                eprintln!("Lead {lead_id} got no reply. It took too long.");
                Err(ChatError::Unavailable)
            }
            Err(_) => {
                eprintln!("Lead {lead_id} got no reply. The task crashed.");
                Err(ChatError::Unavailable)
            }
        }
    }

    pub async fn history(&self, lead_id: u32) -> Result<Vec<ChatMessage>, StoreError> {
        self.store.recent_messages(lead_id, MESSAGES_TO_SHOW).await
    }

    /// True if the buyer has seen a visit that still waits for their yes.
    pub async fn has_pending_visit(&self, lead_id: u32) -> Result<bool, StoreError> {
        let lead = self.store.lead(lead_id).await?;
        Ok(lead.is_some_and(|lead| {
            lead.pending_visit((self.clock)())
                .is_some_and(|pending| pending.shown)
        }))
    }

    fn start_replying(&self, lead_id: u32, now: Instant) -> Result<ReplyingGuard, ChatError> {
        let mut activities = lock(&self.activities);

        // Forget leads who have gone quiet, so this list doesn't grow forever.
        activities.retain(|_, activity| activity.sent.is_used(MINUTE, now) || activity.replying);

        let activity = activities.entry(lead_id).or_default();
        if activity.replying {
            return Err(ChatError::StillReplying);
        }
        if !activity.sent.allow(MAX_MESSAGES_PER_MINUTE, now) {
            return Err(ChatError::TooFast);
        }
        activity.replying = true;

        Ok(ReplyingGuard {
            activities: self.activities.clone(),
            lead_id,
        })
    }
}

/// Loads the chat from the database for every message, the way a PHP request
/// starts fresh each time.
async fn answer<M: ChatModel, S: LeadStore + SettingsStore>(
    model: M,
    toolbox: Toolbox<S>,
    clock: fn() -> NaiveDateTime,
    text: &str,
    client_id: &str,
) -> Result<AgentReply, AgentError> {
    let mut agent = Agent::load(model, toolbox, clock).await?;
    agent.handle(text, Some(client_id)).await
}

/// Helpers for tests in any file.
#[cfg(test)]
pub mod testing {
    use super::*;
    use crate::llm::{AiStatus, Ask, LlmError, Message, Reply, Spent, Tokens, ToolCall};
    use serde_json::json;
    use tokio::sync::Semaphore;

    /// A pretend AI that looks at the buyer's last message:
    /// "fail" is an error, "wait" waits for `finish`, some words call tools (see
    /// `tools_for`), and anything else is repeated back.
    #[derive(Clone)]
    pub struct FakeAi {
        pub finish: Arc<Semaphore>,
        /// Everything the AI was sent, as text.
        pub seen: Arc<Mutex<Vec<String>>>,
        /// What the platform admin sees.
        pub status: Arc<Mutex<AiStatus>>,
    }

    impl FakeAi {
        pub fn new() -> Self {
            Self {
                finish: Arc::new(Semaphore::new(0)),
                seen: Arc::default(),
                status: Arc::default(),
            }
        }
    }

    /// The buyer has to choose everything themselves, so it is all in the message.
    pub const PROPOSE: &str = "propose Green Heights tomorrow at 4:30";
    pub const PROPOSE_AND_BOOK: &str = "propose and book Green Heights tomorrow at 4:30";

    fn tools_for(text: &str) -> Vec<(&'static str, serde_json::Value)> {
        let visit = json!({
            "project_name": "Demo Green Heights", "date_words": "tomorrow", "time_words": "4:30"
        });
        match text {
            "save" => vec![("save_requirements", json!({ "area": "Secret Area" }))],
            "search" => vec![(
                "search_projects",
                json!({ "area": "Baner", "bhk": 2, "budget": "90 lakh" }),
            )],
            "no match" => vec![(
                "search_projects",
                json!({ "area": "<b>Wakad</b>", "bhk": 2, "budget": "80 lakh" }),
            )],
            "contact" => vec![(
                "save_contact",
                json!({ "name": "Asha Test", "phone": "9800000000" }),
            )],
            PROPOSE => vec![("propose_site_visit", visit)],
            PROPOSE_AND_BOOK => vec![
                ("propose_site_visit", visit),
                ("book_site_visit", json!({})),
            ],
            "book" => vec![("book_site_visit", json!({}))],
            _ => vec![],
        }
    }

    impl ChatModel for FakeAi {
        fn status(&self) -> AiStatus {
            lock(&self.status).clone()
        }

        async fn reply(&self, ask: &Ask<'_>) -> Result<Reply, LlmError> {
            let seen = format!("{} {} {:?}", ask.rules, ask.details, ask.history);
            lock(&self.seen).push(seen);
            let text = match ask.history.last() {
                Some(Message::User(text)) => text.as_str(),
                _ => "Saved.",
            };
            match text {
                "fail" => return Err(LlmError::WrongKey),
                "wait" => self.finish.acquire().await.unwrap().forget(),
                _ => {}
            }
            Ok(Reply {
                raw: json!({}),
                text: format!("You said: {text}"),
                tool_calls: tools_for(text)
                    .into_iter()
                    .map(|(name, args)| ToolCall {
                        id: None,
                        name: name.to_string(),
                        args,
                    })
                    .collect(),
                spent: Spent {
                    model: "claude-haiku-5-5".to_string(),
                    tokens: Tokens {
                        input: 1000,
                        cache_write: 0,
                        cache_read: 4000,
                        output: 100,
                    },
                },
            })
        }
    }

    /// In tests it is always Tuesday, 22 December 2026, 14:30.
    pub fn fixed_time() -> NaiveDateTime {
        "2026-12-22T14:30:00".parse().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{FakeAi, fixed_time};
    use super::*;
    use crate::sqlite::SqliteStore;
    use crate::sqlite::testing::{open_in, temp_dir};
    use crate::store::{FAKE_LEAD_ID, Sender};
    use tempfile::TempDir;

    /// Sends a new message and returns only the text of the reply.
    async fn say(
        chat: &ChatService<FakeAi, SqliteStore>,
        lead_id: u32,
        text: &str,
    ) -> Result<String, ChatError> {
        let client_id = crate::token::new_token();
        let reply = chat.send(lead_id, text, &client_id).await?;
        Ok(reply.text)
    }

    async fn service() -> (Arc<ChatService<FakeAi, SqliteStore>>, TempDir) {
        let dir = temp_dir();
        let store = open_in(&dir).await;
        let service = ChatService::new(FakeAi::new(), store, fixed_time);
        (Arc::new(service), dir)
    }

    /// Waits until the AI has been called `count` times.
    async fn wait_for_ai_calls(chat: &ChatService<FakeAi, SqliteStore>, count: usize) {
        let waiting = async {
            while lock(&chat.model.seen).len() < count {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), waiting)
            .await
            .expect("the AI was not called");
    }

    #[tokio::test]
    async fn empty_and_long_messages_never_reach_the_ai() {
        let (chat, _dir) = service().await;

        assert_eq!(say(&chat, 1, "  \n ").await, Err(ChatError::Empty));
        let long = "अ".repeat(MAX_MESSAGE_CHARS + 1);
        assert_eq!(say(&chat, 1, &long).await, Err(ChatError::TooLong));
        assert!(lock(&chat.model.seen).is_empty());

        // The limit counts characters, not bytes, so Hindi gets the full length.
        assert!(say(&chat, 1, &"अ".repeat(MAX_MESSAGE_CHARS)).await.is_ok());
    }

    #[tokio::test]
    async fn a_lead_gets_one_reply_at_a_time_but_other_leads_are_not_blocked() {
        let (chat, _dir) = service().await;
        chat.store
            .run_sql("INSERT INTO leads (id, builder_id, name) VALUES (2, 1, 'Other Test Buyer')")
            .await;
        let slow = tokio::spawn({
            let chat = chat.clone();
            async move { say(&chat, 1, "wait").await }
        });
        wait_for_ai_calls(&chat, 1).await;

        assert_eq!(say(&chat, 1, "Hi").await, Err(ChatError::StillReplying));
        assert_eq!(say(&chat, 2, "Hi").await, Ok("You said: Hi".to_string()));

        chat.model.finish.add_permits(1);
        assert_eq!(slow.await.unwrap(), Ok("You said: wait".to_string()));
        assert_eq!(say(&chat, 1, "Hi").await, Ok("You said: Hi".to_string()));
    }

    #[tokio::test]
    async fn messages_per_minute_are_limited_for_each_lead() {
        let (chat, _dir) = service().await;
        let start = Instant::now();

        for _ in 0..MAX_MESSAGES_PER_MINUTE {
            assert!(chat.start_replying(1, start).is_ok());
        }

        assert_eq!(
            chat.start_replying(1, start).err(),
            Some(ChatError::TooFast)
        );
        assert!(chat.start_replying(2, start).is_ok());
        assert!(chat.start_replying(1, start + MINUTE).is_ok());
    }

    #[tokio::test]
    async fn an_ai_error_is_friendly_and_the_buyer_can_try_again() {
        let (chat, _dir) = service().await;

        let error = say(&chat, 1, "fail").await.unwrap_err();

        assert_eq!(error, ChatError::Unavailable);
        assert!(!error.to_string().contains("API")); // the real problem was a wrong key
        assert!(say(&chat, 1, "Hi").await.is_ok());
    }

    #[tokio::test]
    async fn the_reply_is_saved_even_if_the_buyer_leaves() {
        let (chat, _dir) = service().await;
        let page = tokio::spawn({
            let chat = chat.clone();
            async move { say(&chat, 1, "wait").await }
        });
        wait_for_ai_calls(&chat, 1).await;

        page.abort(); // the buyer closes the page
        chat.model.finish.add_permits(1);

        let saved = async {
            loop {
                let history = chat.history(FAKE_LEAD_ID).await.unwrap();
                if let Some(last) = history.last().filter(|m| m.message.sender == Sender::Ai) {
                    return last.message.text.clone();
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let reply = tokio::time::timeout(Duration::from_secs(10), saved).await;
        assert_eq!(reply.unwrap(), "You said: wait");
    }
}
