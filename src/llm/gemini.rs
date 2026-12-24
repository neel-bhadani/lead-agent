//! Google Gemini's side of `AiService`: what we send and how we read the answer.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Ask, LlmError, Message, Reply, Spent, Tokens, Tool, ToolCall, ToolResult};

pub const URL: &str = "https://generativelanguage.googleapis.com/v1beta/models";

pub fn request_body(ask: &Ask) -> Value {
    let functions: Vec<Value> = ask.tools.iter().map(tool_json).collect();
    let contents: Vec<Value> = ask.history.iter().map(message_json).collect();

    json!({
        "systemInstruction": { "parts": [{ "text": format!("{}\n\n{}", ask.rules, ask.details) }] },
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
    #[serde(default)]
    usage_metadata: UsageMetadata,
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

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct UsageMetadata {
    /// Includes the cached part.
    prompt_token_count: u64,
    cached_content_token_count: u64,
    tool_use_prompt_token_count: u64,
    candidates_token_count: u64,
    /// Thinking is paid for as output.
    thoughts_token_count: u64,
}

impl UsageMetadata {
    fn tokens(&self) -> Tokens {
        let all = self.prompt_token_count + self.tool_use_prompt_token_count;
        Tokens {
            input: all.saturating_sub(self.cached_content_token_count),
            cache_write: 0,
            cache_read: self.cached_content_token_count,
            output: self.candidates_token_count + self.thoughts_token_count,
        }
    }
}

/// Kept separate from the network call so tests can pass in saved JSON.
pub fn parse_response(model: &str, status: u16, body: &str) -> Result<Reply, LlmError> {
    if !(200..300).contains(&status) {
        return Err(parse_error(status, body));
    }

    let unreadable = |_| LlmError::Other("could not read the AI's reply".to_string());
    let response: GeminiResponse = serde_json::from_str(body).map_err(unreadable)?;
    let spent = Spent {
        model: model.to_string(),
        tokens: response.usage_metadata.tokens(),
    };

    let blocked = response.prompt_feedback.and_then(|f| f.block_reason);
    let Some(candidate) = response.candidates.into_iter().next() else {
        let reason = blocked.unwrap_or("unknown".to_string());
        return Err(LlmError::NoReply { reason, spent });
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
        return Err(LlmError::NoReply { reason, spent });
    }

    Ok(Reply {
        raw,
        text: text.trim().to_string(),
        tool_calls,
        spent,
    })
}

fn parse_error(status: u16, body: &str) -> LlmError {
    // The docs say a wrong key is a 401, but the real API sends a 400 with this reason.
    if status == 401 || body.contains("API_KEY_INVALID") {
        return LlmError::WrongKey;
    }
    // The docs say 402. The real API was also seen to send a 429 with this text.
    if status == 402 || body.contains("prepayment credits are depleted") {
        return LlmError::NoCredit;
    }

    match status {
        404 => LlmError::ModelNotFound,
        429 => LlmError::RateLimit,
        503 => LlmError::Busy,
        _ => LlmError::api(status, body),
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::ask;
    use super::*;

    const SUCCESS: &str = include_str!("../../tests/fixtures/gemini/success.json");
    const FUNCTION_CALL: &str = include_str!("../../tests/fixtures/gemini/function_call.json");
    const SEVERAL: &str = include_str!("../../tests/fixtures/gemini/several_function_calls.json");
    const BLOCKED: &str = include_str!("../../tests/fixtures/gemini/blocked.json");
    const WRONG_KEY: &str = include_str!("../../tests/fixtures/gemini/wrong_key.json");
    const NO_CREDIT: &str = include_str!("../../tests/fixtures/gemini/no_credit.json");
    const RATE_LIMIT: &str = include_str!("../../tests/fixtures/gemini/rate_limit.json");
    const BAD_REQUEST: &str = include_str!("../../tests/fixtures/gemini/bad_request.json");
    const SERVER_ERROR: &str = include_str!("../../tests/fixtures/gemini/server_error.json");

    fn parse(status: u16, body: &str) -> Result<Reply, LlmError> {
        parse_response("test-model", status, body)
    }

    #[test]
    fn reads_the_reply_and_skips_thinking() {
        let reply = parse(200, SUCCESS).unwrap();

        assert_eq!(
            reply.text,
            "Happy to help you find a home! What is your budget?"
        );
        assert!(reply.tool_calls.is_empty());
        assert_eq!(reply.spent.model, "test-model");
        assert_eq!(
            (reply.spent.tokens.input, reply.spent.tokens.output),
            (60, 14)
        );
    }

    #[test]
    fn reads_a_tool_call_and_sends_the_response_back_unchanged() {
        let reply = parse(200, FUNCTION_CALL).unwrap();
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
        let body = request_body(&ask(&[], &history));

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
    fn reads_several_tool_calls_and_counts_cached_tokens_once() {
        let reply = parse(200, SEVERAL).unwrap();
        let names: Vec<_> = reply.tool_calls.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["save_requirements", "get_lead"]);
        let expected = Tokens {
            input: 1000,
            cache_write: 0,
            cache_read: 4000,
            output: 100, // with the thinking
        };
        assert_eq!(reply.spent.tokens, expected);
    }

    #[test]
    fn reports_a_blocked_message() {
        let error = parse(200, BLOCKED).unwrap_err();
        assert!(matches!(error, LlmError::NoReply { reason, .. } if reason == "SAFETY"));
    }

    #[test]
    fn each_error_has_its_own_meaning() {
        for (status, body, expected) in [
            (400, WRONG_KEY, LlmError::WrongKey),
            (401, "{}", LlmError::WrongKey),
            (402, "{}", LlmError::NoCredit),
            (429, NO_CREDIT, LlmError::NoCredit),
            (429, RATE_LIMIT, LlmError::RateLimit),
            (404, "{}", LlmError::ModelNotFound),
            (503, SERVER_ERROR, LlmError::Busy),
        ] {
            assert_eq!(parse(status, body), Err(expected));
        }
        assert_eq!(
            parse(400, BAD_REQUEST),
            Err(LlmError::Api {
                status: 400,
                message: "Invalid JSON payload received.".to_string(),
            })
        );
    }

    #[test]
    fn unreadable_json_is_an_error_not_a_crash() {
        assert!(matches!(parse(200, "<html>"), Err(LlmError::Other(_))));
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
        let body = request_body(&ask(&[tool], &history));

        assert_eq!(
            body["tools"][0]["functionDeclarations"][0],
            json!({
                "name": "search_projects",
                "description": "Find projects",
                "parameters": { "type": "object" }
            })
        );
        let system = &body["systemInstruction"]["parts"][0]["text"];
        assert_eq!(system, "Be polite\n\nToday is Tuesday");
        assert_eq!(body["contents"][0]["role"], "user");
        assert_eq!(body["contents"][0]["parts"][0]["text"], "I need a 2 BHK");
        assert_eq!(
            body["contents"][1],
            json!({ "role": "model", "parts": [{ "text": "Which area?" }] })
        );
    }
}
