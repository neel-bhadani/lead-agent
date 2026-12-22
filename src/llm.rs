//! Everything that talks to the AI model. The rest of the app only uses
//! `ChatModel` and `LlmError`, so another provider can be added here later.

use std::fmt;
use std::time::Duration;

use reqwest::header::HeaderValue;
use serde::Deserialize;
use serde_json::{Value, json};

const GEMINI_URL: &str = "https://generativelanguage.googleapis.com/v1beta/models";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How long to wait before each retry. Three entries means up to three retries.
const RETRY_WAITS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];
const MAX_EXTRA_WAIT_MS: u64 = 500;

/// What the app needs from any AI model.
pub trait ChatModel {
    async fn reply(&self, system: &str, message: &str) -> Result<String, LlmError>;
}

/// Everything that can go wrong when asking the model for a reply.
#[derive(Debug, PartialEq)]
pub enum LlmError {
    MissingSetting(&'static str),
    WrongKey,
    RateLimit,
    Busy,
    ModelNotFound,
    NoInternet,
    Timeout,
    NoReply(String),
    Api { status: u16, message: String },
    Other(String),
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::MissingSetting(name) => {
                write!(f, "{name} is missing. Add it to your .env file.")
            }
            Self::WrongKey => write!(
                f,
                "The API key was rejected. Check GEMINI_API_KEY in your .env file."
            ),
            Self::RateLimit => write!(
                f,
                "Rate limit reached (429). Wait a minute and try again. If it keeps happening, the daily free limit may be used up."
            ),
            Self::Busy => write!(
                f,
                "Sorry, the AI is very busy right now. Please try again in a few minutes."
            ),
            Self::ModelNotFound => write!(
                f,
                "The AI model was not found (404). Check MODEL and FALLBACK_MODEL in your .env file."
            ),
            Self::NoInternet => write!(
                f,
                "Could not connect to the AI service. Check your internet connection."
            ),
            Self::Timeout => write!(
                f,
                "Sorry, the AI took too long to answer. Please try again in a few minutes."
            ),
            Self::NoReply(reason) => write!(f, "The AI gave no reply (reason: {reason})."),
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

/// Google Gemini. It has no `Debug` on purpose, so the key can't be printed by accident.
pub struct Gemini {
    client: reqwest::Client,
    api_key: HeaderValue,
    model: String,
    fallback_model: Option<String>,
}

impl Gemini {
    pub fn from_env() -> Result<Self, LlmError> {
        let key = required("GEMINI_API_KEY", std::env::var("GEMINI_API_KEY").ok())?;
        let model = required("MODEL", std::env::var("MODEL").ok())?;

        // Optional, so a missing or blank value just becomes None.
        let fallback_model = required("FALLBACK_MODEL", std::env::var("FALLBACK_MODEL").ok()).ok();

        let mut api_key = HeaderValue::from_str(&key).map_err(|_| LlmError::WrongKey)?;
        api_key.set_sensitive(true); // hides the value in reqwest's debug output

        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()?;

        Ok(Self {
            client,
            api_key,
            model,
            fallback_model,
        })
    }

    /// Sends one request to one model, with no retries.
    async fn send(&self, model: &str, body: &Value) -> Result<String, LlmError> {
        let response = self
            .client
            .post(format!("{GEMINI_URL}/{model}:generateContent"))
            .header("x-goog-api-key", self.api_key.clone())
            .json(body)
            .send()
            .await?;

        let status = response.status().as_u16();
        let body = response.text().await?;

        parse_response(status, &body)
    }
}

impl ChatModel for Gemini {
    async fn reply(&self, system: &str, message: &str) -> Result<String, LlmError> {
        let body = request_body(system, message);

        with_retries(
            &self.model,
            self.fallback_model.as_deref(),
            async |model: &str| self.send(model, &body).await,
            async |wait| tokio::time::sleep(add_random_delay(wait)).await,
        )
        .await
    }
}

/// Tries `model`, retrying when it is busy or times out. If it is still busy
/// at the end, tries `fallback` once.
///
/// `send` and `sleep` are passed in so tests can use fakes: no network, no waiting.
async fn with_retries(
    model: &str,
    fallback: Option<&str>,
    send: impl AsyncFn(&str) -> Result<String, LlmError>,
    sleep: impl AsyncFn(Duration),
) -> Result<String, LlmError> {
    let mut result = send(model).await;

    for wait in RETRY_WAITS {
        if !matches!(result, Err(LlmError::Busy | LlmError::Timeout)) {
            return result;
        }
        eprintln!("AI is busy, trying again...");
        sleep(wait).await;
        result = send(model).await;
    }

    match (result, fallback) {
        (Err(LlmError::Busy), Some(fallback)) => {
            eprintln!("AI is still busy, trying the backup model...");
            match send(fallback).await {
                // Everything failed, so show the friendly message, not the raw error.
                Err(LlmError::Api { .. } | LlmError::Timeout) => Err(LlmError::Busy),
                result => result,
            }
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

fn request_body(system: &str, message: &str) -> Value {
    json!({
        "systemInstruction": { "parts": [{ "text": system }] },
        "contents": [{ "role": "user", "parts": [{ "text": message }] }]
    })
}

// The parts of Gemini's JSON that we use. Serde ignores all other fields.

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiResponse {
    #[serde(default)]
    candidates: Vec<Candidate>,
    prompt_feedback: Option<PromptFeedback>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Candidate {
    content: Option<Content>,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct Content {
    #[serde(default)]
    parts: Vec<Part>,
}

#[derive(Deserialize)]
struct Part {
    #[serde(default)]
    text: String,
    /// True when this part is the model's private thinking, not its answer.
    #[serde(default)]
    thought: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromptFeedback {
    block_reason: Option<String>,
}

/// Kept separate from the network call so tests can pass in saved JSON.
fn parse_response(status: u16, body: &str) -> Result<String, LlmError> {
    if !(200..300).contains(&status) {
        return Err(parse_error(status, body));
    }

    let response: GeminiResponse = serde_json::from_str(body)
        .map_err(|_| LlmError::Other("could not read the AI's reply".to_string()))?;

    let blocked = response.prompt_feedback.and_then(|f| f.block_reason);
    let Some(candidate) = response.candidates.into_iter().next() else {
        return Err(LlmError::NoReply(blocked.unwrap_or("unknown".to_string())));
    };

    let text: String = candidate
        .content
        .map(|c| c.parts)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| !p.thought)
        .map(|p| p.text)
        .collect();

    if text.trim().is_empty() {
        let reason = candidate.finish_reason.unwrap_or("unknown".to_string());
        return Err(LlmError::NoReply(reason));
    }

    Ok(text.trim().to_string())
}

fn parse_error(status: u16, body: &str) -> LlmError {
    // The docs say a wrong key is a 401, but the real API sends a 400 with this reason.
    if status == 401 || body.contains("API_KEY_INVALID") {
        return LlmError::WrongKey;
    }

    match status {
        404 => LlmError::ModelNotFound,
        429 => LlmError::RateLimit,
        503 => LlmError::Busy,
        _ => {
            let json: Value = serde_json::from_str(body).unwrap_or_default();
            let message = json["error"]["message"].as_str().unwrap_or("no details");
            LlmError::Api {
                status,
                message: message.to_string(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const SUCCESS: &str = include_str!("../tests/fixtures/gemini/success.json");
    const BLOCKED: &str = include_str!("../tests/fixtures/gemini/blocked.json");
    const WRONG_KEY: &str = include_str!("../tests/fixtures/gemini/wrong_key.json");
    const RATE_LIMIT: &str = include_str!("../tests/fixtures/gemini/rate_limit.json");
    const BAD_REQUEST: &str = include_str!("../tests/fixtures/gemini/bad_request.json");
    const SERVER_ERROR: &str = include_str!("../tests/fixtures/gemini/server_error.json");

    #[test]
    fn reads_the_reply_and_skips_thinking() {
        assert_eq!(
            parse_response(200, SUCCESS),
            Ok("Happy to help you find a home! What is your budget?".to_string())
        );
    }

    #[test]
    fn reports_a_blocked_message() {
        assert_eq!(
            parse_response(200, BLOCKED),
            Err(LlmError::NoReply("SAFETY".to_string()))
        );
    }

    #[test]
    fn reports_a_wrong_key() {
        assert_eq!(parse_response(400, WRONG_KEY), Err(LlmError::WrongKey));
        assert_eq!(parse_response(401, "{}"), Err(LlmError::WrongKey));
    }

    #[test]
    fn reports_a_rate_limit() {
        assert_eq!(parse_response(429, RATE_LIMIT), Err(LlmError::RateLimit));
    }

    #[test]
    fn reports_an_unknown_model() {
        assert_eq!(parse_response(404, "{}"), Err(LlmError::ModelNotFound));
    }

    #[test]
    fn shows_the_message_for_other_api_errors() {
        assert_eq!(parse_response(400, BAD_REQUEST), Err(bad_request()));
    }

    #[test]
    fn reports_a_busy_model() {
        assert_eq!(parse_response(503, SERVER_ERROR), Err(LlmError::Busy));
    }

    #[test]
    fn unreadable_json_is_an_error_not_a_crash() {
        assert!(matches!(
            parse_response(200, "<html>"),
            Err(LlmError::Other(_))
        ));
    }

    #[test]
    fn missing_or_blank_settings_are_reported() {
        let missing = Err(LlmError::MissingSetting("GEMINI_API_KEY"));

        assert_eq!(required("GEMINI_API_KEY", None), missing);
        assert_eq!(required("GEMINI_API_KEY", Some("  ".to_string())), missing);
    }

    #[test]
    fn request_has_the_system_instruction_and_message() {
        let body = request_body("Be polite", "I need a 2 BHK");

        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "Be polite");
        assert_eq!(body["contents"][0]["role"], "user");
        assert_eq!(body["contents"][0]["parts"][0]["text"], "I need a 2 BHK");
    }

    fn bad_request() -> LlmError {
        LlmError::Api {
            status: 400,
            message: "Invalid JSON payload received.".to_string(),
        }
    }

    fn hello() -> Result<String, LlmError> {
        Ok("Hello".to_string())
    }

    /// Runs `with_retries` against a list of fake answers.
    /// Returns the final result, the models called and the seconds waited.
    async fn run_fake(
        fallback: Option<&str>,
        answers: Vec<Result<String, LlmError>>,
    ) -> (Result<String, LlmError>, Vec<String>, Vec<u64>) {
        let answers = RefCell::new(answers.into_iter());
        let calls = RefCell::new(Vec::new());
        let waits = RefCell::new(Vec::new());

        let result = with_retries(
            "main",
            fallback,
            async |model: &str| {
                calls.borrow_mut().push(model.to_string());
                answers.borrow_mut().next().expect("too many requests")
            },
            async |wait: Duration| waits.borrow_mut().push(wait.as_secs()),
        )
        .await;

        assert!(answers.into_inner().next().is_none(), "too few requests");
        (result, calls.into_inner(), waits.into_inner())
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
        for (status, body) in [(400, WRONG_KEY), (400, BAD_REQUEST), (429, RATE_LIMIT)] {
            let answers = vec![parse_response(status, body)];
            let (result, calls, waits) = run_fake(Some("backup"), answers).await;

            assert_eq!(result, parse_response(status, body));
            assert_eq!(calls, ["main"]);
            assert!(waits.is_empty());
        }
    }

    #[test]
    fn random_delay_is_small() {
        for _ in 0..100 {
            let wait = add_random_delay(Duration::from_secs(1));
            assert!((1000..=1500).contains(&wait.as_millis()));
        }
    }
}
