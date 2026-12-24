//! Everything that talks to an AI model. The rest of the app only uses `ChatModel` and the
//! plain types below, and never learns which provider answers. What is different for each
//! provider is in src/llm/gemini.rs and src/llm/claude.rs.

mod claude;
mod gemini;

use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::header::HeaderValue;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::chat::lock;

/// The longest that all AI calls for one buyer message may take together, with retries.
pub const TIME_FOR_A_REPLY: Duration = Duration::from_secs(28);
/// One request. Shorter than the whole time, so there is some left for another try.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// With less time than this, another try makes no sense.
const SHORTEST_TRY: Duration = Duration::from_secs(3);
/// How long to wait before each retry. Three entries means up to three retries.
const RETRY_WAITS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];
const MAX_EXTRA_WAIT_MS: u64 = 500;
const DEFAULT_CLAUDE_MODEL: &str = "claude-haiku-5-5";

/// Everything the AI gets for one reply.
pub struct Ask<'a> {
    /// The same for every buyer and builder, so a provider can keep it in a cache.
    pub rules: &'a str,
    /// Today's date, the builder's settings and the buyer's saved data.
    pub details: &'a str,
    pub tools: &'a [Tool],
    pub history: &'a [Message],
    /// No new try is started after this moment.
    pub deadline: Instant,
}

/// What the app needs from any AI model.
pub trait ChatModel: Send + Sync {
    fn reply(&self, ask: &Ask) -> impl Future<Output = Result<Reply, LlmError>> + Send;

    /// For the platform admin.
    fn status(&self) -> AiStatus;
}

/// One entry in the chat history.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    User(String),
    /// The AI's full response exactly as it arrived. Only this file looks inside.
    Assistant(Value),
    /// An earlier AI reply loaded from the database, where only the text is kept.
    AssistantText(String),
    ToolResults(Vec<ToolResult>),
}

/// A tool the AI may ask us to run.
pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    /// The inputs, described as JSON Schema. None if the tool takes no inputs.
    pub parameters: Option<Value>,
}

/// The AI asking us to run a tool.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ToolCall {
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub args: Value,
}

/// Our answer to a `ToolCall`, with the same id and name.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub id: Option<String>,
    pub name: String,
    pub output: Value,
}

/// What the AI sent back: text for the buyer, tool calls, or both.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub raw: Value,
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub spent: Spent,
}

/// The tokens of one or more requests to one model.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Spent {
    pub model: String,
    pub tokens: Tokens,
}

/// Each token is counted in only one of these, because they have different prices.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Tokens {
    /// Input that was not in a cache.
    pub input: u64,
    /// Input that was saved in a cache for the next request.
    pub cache_write: u64,
    pub cache_read: u64,
    /// With the model's thinking.
    pub output: u64,
}

/// Everything that can go wrong when asking the model for a reply.
#[derive(Debug, Clone, PartialEq)]
pub enum LlmError {
    MissingSetting(&'static str),
    UnknownProvider,
    WrongKey,
    NoCredit,
    RateLimit,
    Busy,
    ModelNotFound,
    NoInternet,
    Timeout,
    /// The model answered, so it may cost something, but there is nothing to use.
    NoReply {
        reason: String,
        spent: Spent,
    },
    Api {
        status: u16,
        message: String,
    },
    Other(String),
}

impl LlmError {
    /// Any other error, with the provider's own message.
    fn api(status: u16, body: &str) -> Self {
        let json: Value = serde_json::from_str(body).unwrap_or_default();
        let message = json["error"]["message"].as_str().unwrap_or("no details");
        Self::Api {
            status,
            message: message.to_string(),
        }
    }
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::MissingSetting(name) => {
                write!(f, "{name} is missing. Add it to your .env file.")
            }
            Self::UnknownProvider => {
                write!(f, "AI_PROVIDER in your .env file must be gemini or claude.")
            }
            Self::WrongKey => write!(
                f,
                "The AI key was rejected. Check the key of your AI provider in your .env file."
            ),
            Self::NoCredit => write!(
                f,
                "The AI account has no credit left, or its spend limit is reached. Check the \
                 billing page of your AI provider."
            ),
            Self::RateLimit => write!(
                f,
                "Rate limit reached (429). Wait a minute and try again. If it keeps happening, the limit of your AI plan may be used up."
            ),
            Self::Busy => write!(
                f,
                "Sorry, the AI is very busy right now. Please try again in a few minutes."
            ),
            Self::ModelNotFound => write!(
                f,
                "The AI model was not found (404). Check the model names in your .env file."
            ),
            Self::NoInternet => write!(
                f,
                "Could not connect to the AI service. Check your internet connection."
            ),
            Self::Timeout => write!(
                f,
                "Sorry, the AI took too long to answer. Please try again in a few minutes."
            ),
            Self::NoReply { reason, .. } => write!(f, "The AI gave no reply (reason: {reason})."),
            Self::Api { status, message } => {
                write!(f, "The AI service returned an error ({status}): {message}")
            }
            Self::Other(message) => write!(f, "Unexpected problem: {message}"),
        }
    }
}

impl std::error::Error for LlmError {}

impl From<reqwest::Error> for LlmError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else if error.is_connect() {
            Self::NoInternet
        } else {
            Self::Other(error.to_string())
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Provider {
    #[default]
    Gemini,
    Claude,
}

impl Provider {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Gemini => "Google Gemini",
            Self::Claude => "Anthropic Claude",
        }
    }

    /// The names in .env of the key, the model and the fallback model.
    fn settings(&self) -> [&'static str; 3] {
        match self {
            Self::Gemini => ["GEMINI_API_KEY", "MODEL", "FALLBACK_MODEL"],
            Self::Claude => ["ANTHROPIC_API_KEY", "CLAUDE_MODEL", "CLAUDE_FALLBACK_MODEL"],
        }
    }
}

/// What the platform admin sees about the AI. It never has a key or a message.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiStatus {
    pub provider: Provider,
    pub model: String,
    pub fallback_model: Option<String>,
    /// Something that only a person can repair. It goes away with the next good reply.
    pub problem: Option<LlmError>,
}

impl AiStatus {
    pub fn is_gemini(&self) -> bool {
        self.provider == Provider::Gemini
    }

    pub fn problem_text(&self) -> Option<String> {
        let name = self.provider.name();
        let [key, model, fallback] = self.provider.settings();
        Some(match self.problem.as_ref()? {
            LlmError::WrongKey => format!(
                "{name} refuses the key. Check {key} in the .env file and restart the server."
            ),
            LlmError::NoCredit => format!(
                "The {name} account has no credit left, or its spend limit is reached. Add \
                 credit or raise the limit on its billing page."
            ),
            LlmError::ModelNotFound => format!(
                "{name} does not know the model. Check {model} and {fallback} in the .env file \
                 and restart the server."
            ),
            _ => return None,
        })
    }
}

/// The AI provider from .env. It has no `Debug` on purpose, so the key can't be printed by
/// accident.
#[derive(Clone)]
pub struct AiService {
    provider: Provider,
    client: reqwest::Client,
    url: String,
    api_key: HeaderValue,
    model: String,
    fallback_model: Option<String>,
    retry_waits: [Duration; 3],
    problem: Arc<Mutex<Option<LlmError>>>,
}

impl AiService {
    pub fn from_env() -> Result<Self, LlmError> {
        Self::new(|name| std::env::var(name).ok())
    }

    /// `setting` looks up a value by its name in .env.
    fn new(setting: impl Fn(&str) -> Option<String>) -> Result<Self, LlmError> {
        let provider = match required("AI_PROVIDER", setting("AI_PROVIDER")) {
            Err(_) => Provider::Gemini,
            Ok(name) => match name.to_lowercase().as_str() {
                "gemini" => Provider::Gemini,
                "claude" => Provider::Claude,
                _ => return Err(LlmError::UnknownProvider),
            },
        };
        let [key, model, fallback] = provider.settings();
        let key = required(key, setting(key))?;
        let model = match (required(model, setting(model)), provider) {
            (Err(_), Provider::Claude) => DEFAULT_CLAUDE_MODEL.to_string(),
            (model, _) => model?,
        };
        // Optional, so a missing or blank value just becomes None.
        let fallback_model = required(fallback, setting(fallback)).ok();

        let mut api_key = HeaderValue::from_str(&key).map_err(|_| LlmError::WrongKey)?;
        api_key.set_sensitive(true); // hides the value in reqwest's debug output

        Ok(Self {
            provider,
            client: reqwest::Client::builder().build()?,
            url: match provider {
                Provider::Gemini => gemini::URL,
                Provider::Claude => claude::URL,
            }
            .to_string(),
            api_key,
            model,
            fallback_model,
            retry_waits: RETRY_WAITS,
            problem: Arc::default(),
        })
    }

    /// Sends one request to one model, with no retries.
    async fn send(&self, model: &str, body: &Value, timeout: Duration) -> Result<Reply, LlmError> {
        let result = self.send_once(model, body, timeout).await;
        // For the platform admin. A busy model says nothing about the key.
        match &result {
            Ok(_) => *lock(&self.problem) = None,
            Err(error @ (LlmError::WrongKey | LlmError::NoCredit | LlmError::ModelNotFound)) => {
                *lock(&self.problem) = Some(error.clone());
            }
            Err(_) => {}
        }
        result
    }

    async fn send_once(
        &self,
        model: &str,
        body: &Value,
        timeout: Duration,
    ) -> Result<Reply, LlmError> {
        let request = match self.provider {
            Provider::Gemini => self
                .client
                .post(format!("{}/{model}:generateContent", self.url))
                .header("x-goog-api-key", self.api_key.clone())
                .json(body),
            Provider::Claude => {
                let mut body = body.clone();
                body["model"] = json!(model);
                self.client
                    .post(&self.url)
                    .header("x-api-key", self.api_key.clone())
                    .header("anthropic-version", claude::VERSION)
                    .json(&body)
            }
        };
        let response = request
            .timeout(timeout)
            .send()
            .await
            .inspect_err(|_| eprintln!("{}", failure_line(model, None)))?;

        let status = response.status().as_u16();
        if !response.status().is_success() {
            eprintln!("{}", failure_line(model, Some(status)));
        }
        let body = response.text().await?;

        match self.provider {
            Provider::Gemini => gemini::parse_response(model, status, &body),
            Provider::Claude => claude::parse_response(model, status, &body),
        }
    }
}

impl ChatModel for AiService {
    async fn reply(&self, ask: &Ask<'_>) -> Result<Reply, LlmError> {
        let body = match self.provider {
            Provider::Gemini => gemini::request_body(ask),
            Provider::Claude => claude::request_body(ask),
        };

        with_retries(
            &self.model,
            self.fallback_model.as_deref(),
            self.retry_waits,
            || ask.deadline.saturating_duration_since(Instant::now()),
            |model, timeout| {
                let body = &body;
                async move { self.send(&model, body, timeout).await }
            },
            |wait| tokio::time::sleep(wait),
        )
        .await
    }

    fn status(&self) -> AiStatus {
        AiStatus {
            provider: self.provider,
            model: self.model.clone(),
            fallback_model: self.fallback_model.clone(),
            problem: lock(&self.problem).clone(),
        }
    }
}

/// The line for our terminal when a model fails. It is only given the model name
/// and status code, so it can't leak the key or the buyer's message.
fn failure_line(model: &str, status: Option<u16>) -> String {
    match status {
        Some(status) => format!("AI model {model} failed with status {status}."),
        None => format!("AI model {model} failed with no status code (no answer)."),
    }
}

/// Tries `model`, retrying when it is busy or times out. If it is still busy
/// at the end, tries `fallback` once. A rate limit (429) goes to `fallback`
/// straight away, because retrying the same model would only hit the limit again.
/// A wrong key or no credit is never tried again, because it would fail again.
///
/// `left` is the time that is left for all of this. No try and no wait goes over it.
/// `left`, `send` and `sleep` are passed in so tests can use fakes: no network, no waiting.
async fn with_retries<T, Sending, Sleeping>(
    model: &str,
    fallback: Option<&str>,
    waits: [Duration; 3],
    left: impl Fn() -> Duration,
    send: impl Fn(String, Duration) -> Sending,
    sleep: impl Fn(Duration) -> Sleeping,
) -> Result<T, LlmError>
where
    Sending: Future<Output = Result<T, LlmError>>,
    Sleeping: Future<Output = ()>,
{
    let timeout = || left().min(REQUEST_TIMEOUT);
    if left() < SHORTEST_TRY {
        return Err(LlmError::Timeout);
    }
    let mut result = send(model.to_string(), timeout()).await;

    for wait in waits {
        if !matches!(result, Err(LlmError::Busy | LlmError::Timeout)) {
            break;
        }
        let wait = add_random_delay(wait);
        if left() < wait + SHORTEST_TRY {
            break;
        }
        eprintln!("AI is busy, trying again...");
        sleep(wait).await;
        result = send(model.to_string(), timeout()).await;
    }

    match (result, fallback) {
        (Err(LlmError::Busy | LlmError::RateLimit), Some(fallback)) if left() >= SHORTEST_TRY => {
            eprintln!("Trying the backup model...");
            // If everything failed, show the friendly message, not the raw error.
            let result = send(fallback.to_string(), timeout()).await;
            result.or(Err(LlmError::Busy))
        }
        (result, _) => result,
    }
}

/// The random part stops many clients from all retrying at the same moment.
fn add_random_delay(wait: Duration) -> Duration {
    wait + Duration::from_millis(fastrand::u64(0..=MAX_EXTRA_WAIT_MS))
}

/// Treats a blank setting the same as a missing one.
fn required(name: &'static str, value: Option<String>) -> Result<String, LlmError> {
    let value = value.unwrap_or_default().trim().to_string();

    if value.is_empty() {
        Err(LlmError::MissingSetting(name))
    } else {
        Ok(value)
    }
}

/// Helpers for the tests of both providers.
#[cfg(test)]
mod testing {
    use super::*;

    pub fn ask<'a>(tools: &'a [Tool], history: &'a [Message]) -> Ask<'a> {
        Ask {
            rules: "Be polite",
            details: "Today is Tuesday",
            tools,
            history,
            deadline: Instant::now() + TIME_FOR_A_REPLY,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::ask;
    use super::*;
    use axum::http::HeaderMap;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    const KEY: &str = "fake-test-key";

    fn service(settings: &[(&str, &str)]) -> Result<AiService, LlmError> {
        AiService::new(|name| {
            let found = settings.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| value.to_string())
        })
    }

    #[test]
    fn gemini_is_the_default_and_works_with_the_old_settings() {
        let old = [
            ("GEMINI_API_KEY", KEY),
            ("MODEL", "g"),
            ("FALLBACK_MODEL", " "),
        ];
        let status = service(&old).unwrap().status();
        assert_eq!(status.provider, Provider::Gemini);
        assert_eq!((status.model.as_str(), status.fallback_model), ("g", None));
    }

    #[test]
    fn claude_needs_only_its_own_key() {
        let only = [("AI_PROVIDER", "Claude"), ("ANTHROPIC_API_KEY", KEY)];
        let status = service(&only).unwrap().status();
        assert_eq!(status.provider, Provider::Claude);
        assert_eq!(status.model, "claude-haiku-5-5");

        let all = [
            ("AI_PROVIDER", "claude"),
            ("ANTHROPIC_API_KEY", KEY),
            ("CLAUDE_MODEL", "a"),
            ("CLAUDE_FALLBACK_MODEL", "b"),
            ("MODEL", "gemini"),
        ];
        let status = service(&all).unwrap().status();
        assert_eq!(
            (status.model.as_str(), status.fallback_model.as_deref()),
            ("a", Some("b"))
        );
    }

    #[test]
    fn missing_or_wrong_settings_are_reported() {
        let error = |settings: &[(&str, &str)]| service(settings).err();
        let missing = |name| Some(LlmError::MissingSetting(name));
        assert_eq!(error(&[]), missing("GEMINI_API_KEY"));
        assert_eq!(
            error(&[("GEMINI_API_KEY", "  ")]),
            missing("GEMINI_API_KEY")
        );
        assert_eq!(error(&[("GEMINI_API_KEY", KEY)]), missing("MODEL"));
        let no_key = [("AI_PROVIDER", "claude"), ("GEMINI_API_KEY", KEY)];
        assert_eq!(error(&no_key), missing("ANTHROPIC_API_KEY"));
        let other = [("AI_PROVIDER", "other")];
        assert_eq!(error(&other), Some(LlmError::UnknownProvider));
    }

    // Both providers over HTTP, with saved answers from a server on this computer

    type Seen = Arc<Mutex<Vec<(String, HeaderMap, Value)>>>;

    /// Answers with these saved responses in order, and remembers what it was sent.
    async fn saved(provider: &str, answers: &[(u16, &'static str)]) -> (AiService, Seen) {
        let seen = Seen::default();
        let answers = Arc::new(Mutex::new(VecDeque::from(answers.to_vec())));
        let router = axum::Router::new().fallback({
            let seen = seen.clone();
            move |uri: axum::http::Uri, headers: HeaderMap, body: String| async move {
                let body = serde_json::from_str(&body).unwrap();
                lock(&seen).push((uri.to_string(), headers, body));
                let (status, answer) = lock(&answers).pop_front().expect("too many requests");
                (axum::http::StatusCode::from_u16(status).unwrap(), answer)
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await });

        let settings = [
            ("AI_PROVIDER", provider),
            ("GEMINI_API_KEY", KEY),
            ("ANTHROPIC_API_KEY", KEY),
            ("MODEL", "main"),
            ("CLAUDE_MODEL", "main"),
            ("FALLBACK_MODEL", "backup"),
            ("CLAUDE_FALLBACK_MODEL", "backup"),
        ];
        let mut service = service(&settings).unwrap();
        service.url = format!("http://{address}/ai");
        service.client = reqwest::Client::builder().no_proxy().build().unwrap();
        service.retry_waits = [Duration::ZERO; 3];
        (service, seen)
    }

    macro_rules! sample {
        ($name:literal) => {
            include_str!(concat!("../tests/fixtures/", $name, ".json"))
        };
    }

    struct Samples {
        provider: &'static str,
        reply: &'static str,
        one_tool: &'static str,
        several_tools: &'static str,
        busy: (u16, &'static str),
        rate_limit: (u16, &'static str),
        wrong_key: (u16, &'static str),
        no_credit: (u16, &'static str),
    }

    const SAMPLES: [Samples; 2] = [
        Samples {
            provider: "gemini",
            reply: sample!("gemini/success"),
            one_tool: sample!("gemini/function_call"),
            several_tools: sample!("gemini/several_function_calls"),
            busy: (503, sample!("gemini/server_error")),
            rate_limit: (429, sample!("gemini/rate_limit")),
            wrong_key: (400, sample!("gemini/wrong_key")),
            no_credit: (429, sample!("gemini/no_credit")),
        },
        Samples {
            provider: "claude",
            reply: sample!("claude/success"),
            one_tool: sample!("claude/tool_use"),
            several_tools: sample!("claude/several_tools"),
            busy: (529, sample!("claude/busy")),
            rate_limit: (429, sample!("claude/rate_limit")),
            wrong_key: (401, sample!("claude/wrong_key")),
            no_credit: (400, sample!("claude/no_credit")),
        },
    ];

    fn hi() -> [Message; 1] {
        [Message::User("Hi".to_string())]
    }

    #[tokio::test]
    async fn both_providers_give_the_same_kinds_of_replies() {
        for samples in SAMPLES {
            let answers = [
                (200, samples.reply),
                (200, samples.one_tool),
                (200, samples.several_tools),
            ];
            let (ai, _) = saved(samples.provider, &answers).await;
            let mut replies = vec![];
            for _ in answers {
                replies.push(ai.reply(&ask(&[], &hi())).await.unwrap());
            }
            let text = "Happy to help you find a home! What is your budget?";
            assert_eq!(replies[0].text, text);
            let names = |reply: &Reply| -> Vec<String> {
                reply.tool_calls.iter().map(|c| c.name.clone()).collect()
            };
            assert!(names(&replies[0]).is_empty());
            assert_eq!(names(&replies[1]), ["search_projects"]);
            assert_eq!(names(&replies[2]), ["save_requirements", "get_lead"]);
            assert_eq!(replies[2].tool_calls[0].args, json!({ "type": "Shop" }));
            assert_eq!(replies[0].spent.model, "main");
        }
    }

    #[tokio::test]
    async fn each_provider_gets_its_own_address_and_headers() {
        for samples in SAMPLES {
            let (ai, seen) = saved(samples.provider, &[(200, samples.reply)]).await;
            ai.reply(&ask(&[], &hi())).await.unwrap();
            let (path, headers, body) = lock(&seen).pop().unwrap();
            if samples.provider == "claude" {
                assert_eq!(path, "/ai");
                assert_eq!(headers["x-api-key"], KEY);
                assert_eq!(headers["anthropic-version"], "2026-10-21");
                assert_eq!(body["model"], "main");
            } else {
                assert_eq!(path, "/ai/main:generateContent");
                assert_eq!(headers["x-goog-api-key"], KEY);
                assert!(body["model"].is_null());
            }
            assert_eq!(headers["content-type"], "application/json");
            assert!(!format!("{path} {body}").contains(KEY));
        }
    }

    #[tokio::test]
    async fn busy_is_tried_again_and_then_the_fallback_is_used() {
        for samples in SAMPLES {
            let answers = [samples.busy, (200, samples.reply)];
            let (ai, _) = saved(samples.provider, &answers).await;
            assert!(ai.reply(&ask(&[], &hi())).await.is_ok());

            let answers = [samples.rate_limit, (200, samples.reply)];
            let (ai, seen) = saved(samples.provider, &answers).await;
            let reply = ai.reply(&ask(&[], &hi())).await.unwrap();
            assert_eq!(reply.spent.model, "backup"); // its own price
            assert_eq!(lock(&seen).len(), 2);
        }
    }

    #[tokio::test]
    async fn a_wrong_key_or_no_credit_is_sent_once_and_shown_to_the_admin() {
        for samples in SAMPLES {
            for (answer, expected, words) in [
                (samples.wrong_key, LlmError::WrongKey, "refuses the key"),
                (samples.no_credit, LlmError::NoCredit, "no credit left"),
            ] {
                let (ai, seen) = saved(samples.provider, &[answer, (200, samples.reply)]).await;
                assert_eq!(ai.status().problem_text(), None);

                let result = ai.reply(&ask(&[], &hi())).await;
                assert_eq!(result, Err(expected));
                assert_eq!(lock(&seen).len(), 1);
                let text = ai.status().problem_text().unwrap();
                assert!(text.contains(words) && !text.contains(KEY), "{text}");

                // It is gone after the next good reply.
                ai.reply(&ask(&[], &hi())).await.unwrap();
                assert_eq!(ai.status().problem_text(), None);
            }
        }
    }

    #[tokio::test]
    async fn nothing_is_sent_after_the_deadline() {
        let (ai, seen) = saved("claude", &[]).await;
        let history = hi();
        let late = Ask {
            deadline: Instant::now(),
            ..ask(&[], &history)
        };
        assert_eq!(ai.reply(&late).await, Err(LlmError::Timeout));
        assert!(lock(&seen).is_empty());
    }

    // Retries, without a network

    fn bad_request() -> LlmError {
        LlmError::Api {
            status: 400,
            message: "Invalid JSON payload received.".to_string(),
        }
    }

    fn hello() -> Result<String, LlmError> {
        Ok("Hello".to_string())
    }

    type Fake = (Result<String, LlmError>, Vec<String>, Vec<u64>);

    /// Runs `with_retries` against a list of fake answers, without using any time.
    /// Returns the final result, the models called and the seconds waited.
    async fn run_fake(fallback: Option<&str>, answers: Vec<Result<String, LlmError>>) -> Fake {
        run_timed(fallback, answers, Duration::ZERO).await.0
    }

    /// The same if every busy or late answer takes `each`. Also returns the time it all took.
    async fn run_timed(
        fallback: Option<&str>,
        answers: Vec<Result<String, LlmError>>,
        each: Duration,
    ) -> (Fake, Duration) {
        let answers = RefCell::new(answers.into_iter());
        let calls = RefCell::new(Vec::new());
        let waits = RefCell::new(Vec::new());
        let used = Cell::new(Duration::ZERO);

        let result = with_retries(
            "main",
            fallback,
            RETRY_WAITS,
            || TIME_FOR_A_REPLY.saturating_sub(used.get()),
            async |model: String, timeout: Duration| {
                calls.borrow_mut().push(model);
                used.set(used.get() + each.min(timeout));
                answers.borrow_mut().next().expect("too many requests")
            },
            async |wait: Duration| {
                used.set(used.get() + wait);
                waits.borrow_mut().push(wait.as_secs());
            },
        )
        .await;

        assert!(answers.into_inner().next().is_none(), "too few requests");
        ((result, calls.into_inner(), waits.into_inner()), used.get())
    }

    #[tokio::test]
    async fn retries_after_busy_and_timeout() {
        let answers = vec![Err(LlmError::Busy), Err(LlmError::Timeout), hello()];
        let (result, calls, waits) = run_fake(Some("backup"), answers).await;

        assert_eq!(result, hello());
        assert_eq!(calls, ["main", "main", "main"]);
        assert_eq!(waits, [1, 2]);
    }

    #[tokio::test]
    async fn stops_after_three_retries_without_a_fallback() {
        let answers = (0..4).map(|_| Err(LlmError::Busy)).collect();
        let (result, calls, waits) = run_fake(None, answers).await;

        assert_eq!(result, Err(LlmError::Busy));
        assert_eq!(calls.len(), 4);
        assert_eq!(waits, [1, 2, 4]);
    }

    #[tokio::test]
    async fn uses_the_fallback_once_when_still_busy() {
        let mut answers: Vec<_> = (0..4).map(|_| Err(LlmError::Busy)).collect();
        answers.push(hello());
        let (result, calls, _) = run_fake(Some("backup"), answers).await;

        assert_eq!(result, hello());
        assert_eq!(calls, ["main", "main", "main", "main", "backup"]);
    }

    #[tokio::test]
    async fn shows_a_friendly_error_when_the_fallback_fails_too() {
        for fallback_error in [LlmError::Busy, LlmError::Timeout, bad_request()] {
            let mut answers: Vec<_> = (0..4).map(|_| Err(LlmError::Busy)).collect();
            answers.push(Err(fallback_error));
            let (result, calls, _) = run_fake(Some("backup"), answers).await;

            assert_eq!(result, Err(LlmError::Busy));
            assert_eq!(calls.len(), 5);
        }
    }

    #[tokio::test]
    async fn does_not_use_the_fallback_after_timeouts() {
        let answers = (0..4).map(|_| Err(LlmError::Timeout)).collect();
        let (result, calls, _) = run_fake(Some("backup"), answers).await;

        assert_eq!(result, Err(LlmError::Timeout));
        assert_eq!(calls, ["main", "main", "main", "main"]);
    }

    #[tokio::test]
    async fn does_not_retry_other_errors() {
        for error in [LlmError::WrongKey, LlmError::NoCredit, bad_request()] {
            let (result, calls, waits) = run_fake(Some("backup"), vec![Err(error.clone())]).await;

            assert_eq!(result, Err(error));
            assert_eq!(calls, ["main"]);
            assert!(waits.is_empty());
        }
    }

    #[tokio::test]
    async fn everything_together_takes_less_than_30_seconds() {
        let limit = Duration::from_secs(30);
        // The slowest case: no answer at all.
        let answers = vec![Err(LlmError::Timeout), Err(LlmError::Timeout)];
        let (fake, used) = run_timed(Some("backup"), answers, Duration::from_secs(60)).await;
        assert_eq!(fake.0, Err(LlmError::Timeout));
        assert!(used < limit, "{used:?}");

        // Slow and busy: there are fewer retries, but the fallback still gets its try.
        let answers = vec![
            Err(LlmError::Busy),
            Err(LlmError::Busy),
            Err(LlmError::Busy),
            hello(),
        ];
        let (fake, used) = run_timed(Some("backup"), answers, Duration::from_secs(6)).await;
        assert_eq!(fake.0, hello());
        assert_eq!(fake.1, ["main", "main", "main", "backup"]);
        assert!(used < limit, "{used:?}");
    }

    #[tokio::test]
    async fn a_rate_limit_uses_the_fallback_straight_away() {
        let answers = vec![Err(LlmError::RateLimit), hello()];
        let (result, calls, waits) = run_fake(Some("backup"), answers).await;

        assert_eq!(result, hello());
        assert_eq!(calls, ["main", "backup"]);
        assert!(waits.is_empty());
    }

    #[tokio::test]
    async fn a_rate_limit_during_retries_also_uses_the_fallback() {
        let answers = vec![Err(LlmError::Busy), Err(LlmError::RateLimit), hello()];
        let (result, calls, waits) = run_fake(Some("backup"), answers).await;

        assert_eq!(result, hello());
        assert_eq!(calls, ["main", "main", "backup"]);
        assert_eq!(waits, [1]);
    }

    #[tokio::test]
    async fn after_a_rate_limit_the_fallback_is_tried_only_once() {
        for fallback_error in [
            LlmError::RateLimit,
            LlmError::Busy,
            LlmError::Timeout,
            LlmError::ModelNotFound,
            bad_request(),
        ] {
            let answers = vec![Err(LlmError::RateLimit), Err(fallback_error)];
            let (result, calls, waits) = run_fake(Some("backup"), answers).await;

            assert_eq!(result, Err(LlmError::Busy)); // the friendly message
            assert_eq!(calls, ["main", "backup"]);
            assert!(waits.is_empty());
        }
    }

    #[tokio::test]
    async fn a_rate_limit_without_a_fallback_is_not_retried() {
        let answers = vec![Err(LlmError::RateLimit)];
        let (result, calls, waits) = run_fake(None, answers).await;

        assert_eq!(result, Err(LlmError::RateLimit));
        assert_eq!(calls, ["main"]);
        assert!(waits.is_empty());
    }

    #[test]
    fn the_failure_line_has_only_the_model_and_status() {
        assert_eq!(
            failure_line("fake-model", Some(429)),
            "AI model fake-model failed with status 429."
        );
        assert_eq!(
            failure_line("fake-model", None),
            "AI model fake-model failed with no status code (no answer)."
        );
    }

    #[test]
    fn random_delay_is_small() {
        for _ in 0..100 {
            let wait = add_random_delay(Duration::from_secs(1));
            assert!((1000..=1500).contains(&wait.as_millis()));
        }
    }
}
