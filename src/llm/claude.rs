//! Anthropic Claude's side of `AiService`: the Messages API with tool use.
//! https://platform.claude.com/docs/en/api/messages

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Ask, LlmError, Message, Reply, Spent, Tokens, Tool, ToolCall, ToolResult};

pub const URL: &str = "https://api.anthropic.com/v1/messages";
pub const VERSION: &str = "2026-10-21";
/// Claude's thinking counts too, so this must be much more than a short reply needs.
const MAX_TOKENS: u32 = 8000;

/// The tools and rules are the same for every buyer and builder, so Claude keeps them in
/// its cache for 5 minutes and reads them for a tenth of the price. The mark is on the last
/// part that stays the same. Everything about one buyer comes after it.
pub fn request_body(ask: &Ask) -> Value {
    let tools: Vec<Value> = ask.tools.iter().map(tool_json).collect();
    let messages: Vec<Value> = ask.history.iter().map(message_json).collect();

    json!({
        "max_tokens": MAX_TOKENS,
        "tools": tools,
        "system": [
            {
                "type": "text",
                "text": ask.rules,
                "cache_control": { "type": "ephemeral" }
            },
            { "type": "text", "text": ask.details }
        ],
        "messages": messages
    })
}

fn tool_json(tool: &Tool) -> Value {
    let no_inputs = || json!({ "type": "object", "properties": {} });
    json!({
        "name": tool.name,
        "description": tool.description,
        "input_schema": tool.parameters.clone().unwrap_or_else(no_inputs)
    })
}

fn message_json(message: &Message) -> Value {
    match message {
        Message::User(text) => json!({ "role": "user", "content": text }),
        // Complete and untouched: Claude checks its own thinking blocks.
        Message::Assistant(content) => json!({ "role": "assistant", "content": content }),
        Message::AssistantText(text) => json!({ "role": "assistant", "content": text }),
        // All results of one reply go together in one message.
        Message::ToolResults(results) => {
            let results: Vec<Value> = results.iter().map(tool_result_json).collect();
            json!({ "role": "user", "content": results })
        }
    }
}

fn tool_result_json(result: &ToolResult) -> Value {
    let mut block = json!({
        "type": "tool_result",
        "tool_use_id": result.id,
        "content": result.output.to_string()
    });
    if !result.output["error"].is_null() {
        block["is_error"] = json!(true);
    }
    block
}

// The parts of Claude's JSON that we use. Serde ignores all other fields.

#[derive(Deserialize)]
struct ClaudeResponse {
    /// Kept as raw JSON so we can send it back unchanged.
    content: Value,
    stop_reason: Option<String>,
    #[serde(default)]
    usage: Usage,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block {
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    /// Thinking, and kinds of blocks that may come later.
    #[serde(other)]
    Other,
}

/// The four numbers don't overlap. Some may be null.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Usage {
    input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

/// Kept separate from the network call so tests can pass in saved JSON.
pub fn parse_response(model: &str, status: u16, body: &str) -> Result<Reply, LlmError> {
    if !(200..300).contains(&status) {
        return Err(parse_error(status, body));
    }

    let unreadable = |_| LlmError::Other("could not read the AI's reply".to_string());
    let response: ClaudeResponse = serde_json::from_str(body).map_err(unreadable)?;
    let blocks = Vec::<Block>::deserialize(&response.content).map_err(unreadable)?;
    let usage = response.usage;
    let spent = Spent {
        model: model.to_string(),
        tokens: Tokens {
            input: usage.input_tokens.unwrap_or(0),
            cache_write: usage.cache_creation_input_tokens.unwrap_or(0),
            cache_read: usage.cache_read_input_tokens.unwrap_or(0),
            output: usage.output_tokens.unwrap_or(0),
        },
    };

    let reason = response.stop_reason.unwrap_or("unknown".to_string());
    let mut text = String::new();
    let mut tool_calls = Vec::new();
    for block in blocks {
        match block {
            Block::Text { text: part } => text.push_str(&part),
            Block::ToolUse { id, name, input } => tool_calls.push(ToolCall {
                id: Some(id),
                name,
                args: input,
            }),
            Block::Other => {}
        }
    }

    // Anything else is a refusal or was cut off. A tool call may then be incomplete, so it
    // must not run.
    let is_complete = match reason.as_str() {
        "tool_use" => !tool_calls.is_empty(),
        "end_turn" | "stop_sequence" => tool_calls.is_empty() && !text.trim().is_empty(),
        _ => false,
    };
    if !is_complete {
        return Err(LlmError::NoReply { reason, spent });
    }

    Ok(Reply {
        raw: response.content,
        text: text.trim().to_string(),
        tool_calls,
        spent,
    })
}

fn parse_error(status: u16, body: &str) -> LlmError {
    let json: Value = serde_json::from_str(body).unwrap_or_default();
    let error = &json["error"];
    let message = error["message"].as_str().unwrap_or_default();
    // An empty balance is a 400, and a reached spend limit a 429.
    let no_credit = status == 402
        || message.contains("credit balance is too low")
        || error["details"]["error_code"] == "enforced_spend_limit_reached";
    if no_credit {
        return LlmError::NoCredit;
    }

    match status {
        401 | 403 => LlmError::WrongKey,
        404 => LlmError::ModelNotFound,
        429 => LlmError::RateLimit,
        // Problems on their side that usually pass. 529 means overloaded.
        500 | 502 | 503 | 504 | 529 => LlmError::Busy,
        _ => LlmError::api(status, body),
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::ask;
    use super::*;

    const SUCCESS: &str = include_str!("../../tests/fixtures/claude/success.json");
    const TOOL_USE: &str = include_str!("../../tests/fixtures/claude/tool_use.json");
    const SEVERAL: &str = include_str!("../../tests/fixtures/claude/several_tools.json");
    const REFUSAL: &str = include_str!("../../tests/fixtures/claude/refusal.json");
    const CUT_OFF: &str = include_str!("../../tests/fixtures/claude/cut_off.json");
    const BUSY: &str = include_str!("../../tests/fixtures/claude/busy.json");
    const RATE_LIMIT: &str = include_str!("../../tests/fixtures/claude/rate_limit.json");
    const WRONG_KEY: &str = include_str!("../../tests/fixtures/claude/wrong_key.json");
    const NO_CREDIT: &str = include_str!("../../tests/fixtures/claude/no_credit.json");
    const SPEND_LIMIT: &str = include_str!("../../tests/fixtures/claude/spend_limit.json");
    const BAD_REQUEST: &str = include_str!("../../tests/fixtures/claude/bad_request.json");

    fn parse(status: u16, body: &str) -> Result<Reply, LlmError> {
        parse_response("claude-haiku-5-5", status, body)
    }

    #[test]
    fn reads_the_reply_and_the_tokens() {
        let reply = parse(200, SUCCESS).unwrap();
        assert_eq!(
            reply.text,
            "Happy to help you find a home! What is your budget?"
        );
        assert!(reply.tool_calls.is_empty());
        let expected = Tokens {
            input: 700,
            cache_write: 4200,
            cache_read: 0,
            output: 60,
        };
        assert_eq!(reply.spent.tokens, expected);
    }

    #[test]
    fn sends_the_response_back_complete_with_the_result() {
        let reply = parse(200, TOOL_USE).unwrap();
        let call = reply.tool_calls[0].clone();
        assert_eq!(call.name, "search_projects");
        assert_eq!(call.args["budget"], "90 lakh");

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

        // With the thinking block and its signature.
        let original: Value = serde_json::from_str(TOOL_USE).unwrap();
        assert_eq!(
            body["messages"][1],
            json!({ "role": "assistant", "content": original["content"] })
        );
        assert_eq!(
            body["messages"][2],
            json!({ "role": "user", "content": [{
                "type": "tool_result", "tool_use_id": "toolu_sample_1",
                "content": "{\"matches\":[]}"
            }] })
        );
    }

    #[test]
    fn several_results_go_back_in_one_message() {
        let reply = parse(200, SEVERAL).unwrap();
        assert_eq!(reply.tool_calls.len(), 2);
        let result = |call: &ToolCall, output| ToolResult {
            id: call.id.clone(),
            name: call.name.clone(),
            output,
        };
        let results = vec![
            result(&reply.tool_calls[0], json!({ "error": "wrong" })),
            result(&reply.tool_calls[1], json!({ "ok": true })),
        ];
        let body = request_body(&ask(&[], &[Message::ToolResults(results)]));

        let content = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["tool_use_id"], "toolu_sample_1");
        assert_eq!(content[0]["is_error"], true);
        assert_eq!(content[1]["tool_use_id"], "toolu_sample_2");
        assert!(content[1]["is_error"].is_null());
    }

    #[test]
    fn the_rules_are_cached_but_nothing_about_the_buyer() {
        let tool = |parameters| Tool {
            name: "get_lead",
            description: "Get the buyer",
            parameters,
        };
        let tools = [tool(None), tool(Some(json!({ "type": "object" })))];
        let history = [
            Message::User("I need a 2 BHK".to_string()),
            Message::AssistantText("Which area?".to_string()),
        ];
        let body = request_body(&ask(&tools, &history));

        assert_eq!(
            body["system"],
            json!([
                {
                    "type": "text", "text": "Be polite",
                    "cache_control": { "type": "ephemeral" }
                },
                { "type": "text", "text": "Today is Tuesday" }
            ])
        );
        assert_eq!(
            body["tools"][0]["input_schema"],
            json!({ "type": "object", "properties": {} })
        );
        assert_eq!(
            body["tools"][1]["input_schema"],
            json!({ "type": "object" })
        );
        assert_eq!(
            body["messages"],
            json!([
                { "role": "user", "content": "I need a 2 BHK" },
                { "role": "assistant", "content": "Which area?" }
            ])
        );
        // This API version refuses these.
        for name in ["temperature", "top_p", "top_k"] {
            assert!(body[name].is_null());
        }
    }

    #[test]
    fn a_refused_or_cut_off_reply_runs_no_tools_but_is_counted() {
        for (body, expected, output) in [(REFUSAL, "refusal", 5), (CUT_OFF, "max_tokens", 8000)] {
            let Err(LlmError::NoReply { reason, spent }) = parse(200, body) else {
                panic!("{expected} was used");
            };
            assert_eq!(reason, expected);
            assert_eq!(spent.tokens.output, output);
        }
    }

    #[test]
    fn each_error_has_its_own_meaning() {
        for (status, body, expected) in [
            (529, BUSY, LlmError::Busy),
            (500, "{}", LlmError::Busy),
            (503, "<html>", LlmError::Busy),
            (429, RATE_LIMIT, LlmError::RateLimit),
            (401, WRONG_KEY, LlmError::WrongKey),
            (400, NO_CREDIT, LlmError::NoCredit),
            (429, SPEND_LIMIT, LlmError::NoCredit),
            (402, "{}", LlmError::NoCredit),
            (404, "{}", LlmError::ModelNotFound),
        ] {
            assert_eq!(parse(status, body), Err(expected));
        }
        let error = parse(400, BAD_REQUEST);
        assert!(matches!(error, Err(LlmError::Api { status: 400, .. })));
        assert!(matches!(parse(200, "<html>"), Err(LlmError::Other(_))));
    }
}
