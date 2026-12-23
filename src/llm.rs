//! Everything that talks to the AI model. The rest of the app only uses
//! `ChatModel` and the plain types below, so another provider can be added later.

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
pub trait ChatModel: Send + Sync {
    fn reply(
        &self,
        system: &str,
        tools: &[Tool],
        history: &[Message],
    ) -> impl Future<Output = Result<Reply, LlmError>> + Send;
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
#[derive(Clone)]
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
    async fn send(&self, model: &str, body: &Value) -> Result<Reply, LlmError> {
        let response = self
            .client
            .post(format!("{GEMINI_URL}/{model}:generateContent"))
            .header("x-goog-api-key", self.api_key.clone())
            .json(body)
            .send()
            .await
            .inspect_err(|_| eprintln!("{}", failure_line(model, None)))?;

        let status = response.status().as_u16();
        if !response.status().is_success() {
            eprintln!("{}", failure_line(model, Some(status)));
        }
        let body = response.text().await?;

        parse_response(status, &body)
    }
}

impl ChatModel for Gemini {
    async fn reply(
        &self,
        system: &str,
        tools: &[Tool],
        history: &[Message],
    ) -> Result<Reply, LlmError> {
        let body = request_body(system, tools, history);

        with_retries(
            &self.model,
            self.fallback_model.as_deref(),
            |model| {
                let body = &body;
                async move { self.send(&model, body).await }
            },
            |wait| tokio::time::sleep(add_random_delay(wait)),
        )
        .await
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
///
/// `send` and `sleep` are passed in so tests can use fakes: no network, no waiting.
async fn with_retries<T, Sending, Sleeping>(
    model: &str,
    fallback: Option<&str>,
    send: impl Fn(String) -> Sending,
    sleep: impl Fn(Duration) -> Sleeping,
) -> Result<T, LlmError>
where
    Sending: Future<Output = Result<T, LlmError>>,
    Sleeping: Future<Output = ()>,
{
    let mut result = send(model.to_string()).await;

    for wait in RETRY_WAITS {
        if !matches!(result, Err(LlmError::Busy | LlmError::Timeout)) {
            break;
        }
        eprintln!("AI is busy, trying again...");
        sleep(wait).await;
        result = send(model.to_string()).await;
    }

    match (result, fallback) {
        (Err(LlmError::Busy | LlmError::RateLimit), Some(fallback)) => {
            eprintln!("Trying the backup model...");
            // If everything failed, show the friendly message, not the raw error.
            send(fallback.to_string()).await.or(Err(LlmError::Busy))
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

fn request_body(system: &str, tools: &[Tool], history: &[Message]) -> Value {
    let functions: Vec<Value> = tools.iter().map(tool_json).collect();
    let contents: Vec<Value> = history.iter().map(message_json).collect();

    json!({
        "systemInstruction": { "parts": [{ "text": system }] },
        "tools": [{ "functionDeclarations": functions }],
        "contents": contents
    })
}

fn tool_json(tool: &Tool) -> Value {
    let mut function = json!({ "name": tool.name, "description": tool.description });
    if let Some(parameters) = &tool.parameters {
        function["parameters"] = parameters.clone();
    }
    function
}

fn message_json(message: &Message) -> Value {
    match message {
        Message::User(text) => json!({ "role": "user", "parts": [{ "text": text }] }),
        // Sent back untouched: Gemini rejects tool calls without their thoughtSignature.
        Message::Assistant(raw) => raw.clone(),
        Message::AssistantText(text) => json!({ "role": "model", "parts": [{ "text": text }] }),
        Message::ToolResults(results) => {
            let parts: Vec<Value> = results.iter().map(tool_result_json).collect();
            json!({ "role": "user", "parts": parts })
        }
    }
}

fn tool_result_json(result: &ToolResult) -> Value {
    let mut response = json!({ "name": result.name, "response": result.output });
    if let Some(id) = &result.id {
        response["id"] = json!(id);
    }
    json!({ "functionResponse": response })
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
    /// Kept as raw JSON so we can send it back unchanged.
    content: Option<Value>,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct Content {
    #[serde(default)]
    parts: Vec<Part>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Part {
    #[serde(default)]
    text: String,
    /// True when this part is the model's private thinking, not its answer.
    #[serde(default)]
    thought: bool,
    function_call: Option<ToolCall>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromptFeedback {
    block_reason: Option<String>,
}

/// Kept separate from the network call so tests can pass in saved JSON.
fn parse_response(status: u16, body: &str) -> Result<Reply, LlmError> {
    if !(200..300).contains(&status) {
        return Err(parse_error(status, body));
    }

    let unreadable = |_| LlmError::Other("could not read the AI's reply".to_string());
    let response: GeminiResponse = serde_json::from_str(body).map_err(unreadable)?;

    let blocked = response.prompt_feedback.and_then(|f| f.block_reason);
    let Some(candidate) = response.candidates.into_iter().next() else {
        return Err(LlmError::NoReply(blocked.unwrap_or("unknown".to_string())));
    };

    let raw = candidate.content.unwrap_or_else(|| json!({}));
    let content = Content::deserialize(&raw).map_err(unreadable)?;

    let mut text = String::new();
    let mut tool_calls = Vec::new();
    for part in content.parts {
        if !part.thought {
            text.push_str(&part.text);
        }
        tool_calls.extend(part.function_call);
    }

    if text.trim().is_empty() && tool_calls.is_empty() {
        let reason = candidate.finish_reason.unwrap_or("unknown".to_string());
        return Err(LlmError::NoReply(reason));
    }

    Ok(Reply {
        raw,
        text: text.trim().to_string(),
        tool_calls,
    })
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
    const FUNCTION_CALL: &str = include_str!("../tests/fixtures/gemini/function_call.json");
    const BLOCKED: &str = include_str!("../tests/fixtures/gemini/blocked.json");
    const WRONG_KEY: &str = include_str!("../tests/fixtures/gemini/wrong_key.json");
    const RATE_LIMIT: &str = include_str!("../tests/fixtures/gemini/rate_limit.json");
    const BAD_REQUEST: &str = include_str!("../tests/fixtures/gemini/bad_request.json");
    const SERVER_ERROR: &str = include_str!("../tests/fixtures/gemini/server_error.json");

    #[test]
    fn reads_the_reply_and_skips_thinking() {
        let reply = parse_response(200, SUCCESS).unwrap();

        assert_eq!(
            reply.text,
            "Happy to help you find a home! What is your budget?"
        );
        assert!(reply.tool_calls.is_empty());
    }

    #[test]
    fn reads_a_tool_call_and_sends_the_response_back_unchanged() {
        let reply = parse_response(200, FUNCTION_CALL).unwrap();
        let call = reply.tool_calls[0].clone();
        assert_eq!(call.name, "search_projects");
        assert_eq!(call.args["max_price_lakh"], 90);

        let history = [
            Message::User("2 BHK in Baner under 90 lakh".to_string()),
            Message::Assistant(reply.raw),
            Message::ToolResults(vec![ToolResult {
                id: call.id,
                name: call.name,
                output: json!({ "matches": [] }),
            }]),
        ];
        let body = request_body("Be polite", &[], &history);

        let original: Value = serde_json::from_str(FUNCTION_CALL).unwrap();
        assert_eq!(body["contents"][1], original["candidates"][0]["content"]);
        assert_eq!(
            body["contents"][1]["parts"][0]["thoughtSignature"],
            "sample-signature=="
        );
        assert_eq!(
            body["contents"][2],
            json!({ "role": "user", "parts": [{ "functionResponse": {
                "id": "call-1", "name": "search_projects", "response": { "matches": [] }
            } }] })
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
    fn request_has_the_system_instruction_tools_and_message() {
        let tool = Tool {
            name: "search_projects",
            description: "Find projects",
            parameters: Some(json!({ "type": "object" })),
        };
        let history = [
            Message::User("I need a 2 BHK".to_string()),
            Message::AssistantText("Which area?".to_string()),
        ];
        let body = request_body("Be polite", &[tool], &history);

        assert_eq!(
            body["tools"][0]["functionDeclarations"][0],
            json!({
                "name": "search_projects",
                "description": "Find projects",
                "parameters": { "type": "object" }
            })
        );

        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "Be polite");
        assert_eq!(body["contents"][0]["role"], "user");
        assert_eq!(body["contents"][0]["parts"][0]["text"], "I need a 2 BHK");
        assert_eq!(
            body["contents"][1],
            json!({ "role": "model", "parts": [{ "text": "Which area?" }] })
        );
    }

    fn bad_request() -> LlmError {
        LlmError::Api {
            status: 400,
            message: "Invalid JSON payload received.".to_string(),
        }
    }

    /// The saved error, typed to fit the String answers `run_fake` uses.
    fn saved_error(status: u16, body: &str) -> Result<String, LlmError> {
        parse_response(status, body).map(|reply| reply.text)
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
            async |model: String| {
                calls.borrow_mut().push(model);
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
        for (status, body) in [(400, WRONG_KEY), (400, BAD_REQUEST)] {
            let answers = vec![saved_error(status, body)];
            let (result, calls, waits) = run_fake(Some("backup"), answers).await;

            assert_eq!(result, saved_error(status, body));
            assert_eq!(calls, ["main"]);
            assert!(waits.is_empty());
        }
    }

    #[tokio::test]
    async fn a_rate_limit_uses_the_fallback_straight_away() {
        let answers = vec![saved_error(429, RATE_LIMIT), hello()];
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
