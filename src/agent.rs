//! The agent loop: ask the AI, run the tool it wants, send back the result,
//! and repeat until it answers the buyer in plain text.

use serde_json::{Value, json};

use crate::llm::{ChatModel, LlmError, Message, Tool, ToolCall, ToolResult};
use crate::projects::{Project, search_projects};

/// The most AI calls allowed for one buyer message.
const MAX_AI_CALLS: usize = 5;
const MAX_BHK: u64 = 10;
/// 100 crore. A bigger number usually means the AI sent rupees instead of lakh.
const MAX_BUDGET_LAKH: u64 = 10_000;

const LIMIT_MESSAGE: &str = "Sorry, I'm having trouble finding that right now. \
Could you please tell me again what you are looking for?";

const SYSTEM_INSTRUCTION: &str = "\
You are a polite real estate assistant for a small agency in India. \
Reply in 2-3 short sentences. \
Ask only one question at a time.

Before you call search_projects, the buyer must have told you their area, BHK \
and maximum budget. If any of these is missing, ask for one missing detail at a \
time. Never guess or assume a missing detail. \
Budgets are in lakh rupees, and 1 crore is 100 lakh. \
If the buyer changes a requirement, search again.

Only suggest projects returned by search_projects in this chat, with their exact \
names and prices. Never invent projects, prices or other details. \
If nothing matches, say so honestly and ask if the buyer can change the budget \
or area. \
If the tool returns an error, correct the inputs or ask the buyer.

You cannot book visits or contact a salesperson yet, so do not promise to. \
Never ask about caste or religion, or use them to judge a buyer.";

pub struct Agent<M> {
    model: M,
    projects: Vec<Project>,
    history: Vec<Message>,
}

impl<M: ChatModel> Agent<M> {
    pub fn new(model: M, projects: Vec<Project>) -> Self {
        Self {
            model,
            projects,
            history: Vec::new(),
        }
    }

    /// Handles one buyer message and returns the text to show them.
    pub async fn handle(&mut self, message: &str) -> Result<String, LlmError> {
        let start = self.history.len();
        self.history.push(Message::User(message.to_string()));

        match self.run_loop().await {
            Ok(Some(text)) => Ok(text),
            Ok(None) => {
                // Remember what the buyer said, but drop the unfinished tool calls.
                self.history.truncate(start + 1);
                Ok(LIMIT_MESSAGE.to_string())
            }
            Err(error) => {
                // Forget this message, so the buyer can simply send it again.
                self.history.truncate(start);
                Err(error)
            }
        }
    }

    /// Returns None if the AI still wants tools after MAX_AI_CALLS.
    async fn run_loop(&mut self) -> Result<Option<String>, LlmError> {
        let tools = [search_projects_tool()];

        for _ in 0..MAX_AI_CALLS {
            let reply = self
                .model
                .reply(SYSTEM_INSTRUCTION, &tools, &self.history)
                .await?;
            self.history.push(Message::Assistant(reply.raw));

            if reply.tool_calls.is_empty() {
                return Ok(Some(reply.text));
            }

            let results = reply
                .tool_calls
                .into_iter()
                .map(|call| run_tool(call, &self.projects))
                .collect();
            self.history.push(Message::ToolResults(results));
        }

        Ok(None)
    }
}

/// Describes the tool to the AI. The AI never runs it, it only asks us to.
fn search_projects_tool() -> Tool {
    Tool {
        name: "search_projects",
        description: "Find projects in one area with an exact BHK, at or below a maximum price. \
            Use only after the buyer has given their area, BHK and budget.",
        parameters: json!({
            "type": "object",
            "properties": {
                "area": { "type": "string", "description": "Area name, e.g. Baner" },
                "bhk": { "type": "integer", "description": "Number of bedrooms, e.g. 2" },
                "max_price_lakh": {
                    "type": "integer",
                    "description": "Maximum budget in lakh rupees, e.g. 90. 1 crore is 100."
                }
            },
            "required": ["area", "bhk", "max_price_lakh"]
        }),
    }
}

/// Runs the tool the AI asked for. A mistake by the AI becomes an error it can
/// read and fix, not a crash.
fn run_tool(call: ToolCall, projects: &[Project]) -> ToolResult {
    let result = match call.name.as_str() {
        "search_projects" => SearchInput::parse(&call.args)
            .map(|input| search_projects(projects, &input.area, input.bhk, input.max_price_lakh)),
        name => Err(format!(
            "Unknown tool '{name}'. The only tool is search_projects."
        )),
    };

    println!("{}", log_line(&call, &result));

    let output = match result {
        Ok(matches) => json!({ "matches": matches }),
        Err(message) => json!({ "error": message }),
    };

    ToolResult {
        id: call.id,
        name: call.name,
        output,
    }
}

fn log_line(call: &ToolCall, result: &Result<Vec<Project>, String>) -> String {
    let args = ["area", "bhk", "max_price_lakh"]
        .map(|name| match &call.args[name] {
            Value::Null => "?".to_string(),
            Value::String(text) => text.clone(),
            other => other.to_string(),
        })
        .join(", ");

    let outcome = match result {
        Ok(matches) if matches.len() == 1 => "1 match".to_string(),
        Ok(matches) => format!("{} matches", matches.len()),
        Err(message) => format!("error: {message}"),
    };

    format!("[tool] {}({args}) -> {outcome}", call.name)
}

/// Tool inputs that have been checked.
struct SearchInput {
    area: String,
    bhk: u8,
    max_price_lakh: u32,
}

impl SearchInput {
    fn parse(args: &Value) -> Result<Self, String> {
        let area = args["area"].as_str().unwrap_or_default().trim();
        if area.is_empty() {
            return Err("area must be a non-empty area name.".to_string());
        }

        let bhk = whole_number(&args["bhk"])
            .filter(|n| (1..=MAX_BHK).contains(n))
            .ok_or(format!("bhk must be a whole number from 1 to {MAX_BHK}."))?;

        let max_price_lakh = whole_number(&args["max_price_lakh"])
            .filter(|n| (1..=MAX_BUDGET_LAKH).contains(n))
            .ok_or(format!(
                "max_price_lakh must be a whole number from 1 to {MAX_BUDGET_LAKH}, \
                 in lakh rupees (1 crore = 100 lakh)."
            ))?;

        Ok(Self {
            area: area.to_string(),
            // Safe: both numbers were range-checked above.
            bhk: bhk as u8,
            max_price_lakh: max_price_lakh as u32,
        })
    }
}

/// Accepts 2 and also 2.0, because JSON does not separate whole numbers from decimals.
fn whole_number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|n| *n >= 0.0 && n.fract() == 0.0)
            .map(|n| n as u64)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Reply;
    use crate::projects::fake_projects;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    type FakeReply = Result<Reply, LlmError>;

    /// A pretend AI: gives prepared replies in order and records what it was sent.
    struct FakeAi {
        replies: RefCell<VecDeque<FakeReply>>,
        seen: RefCell<Vec<Vec<Message>>>,
    }

    impl ChatModel for FakeAi {
        async fn reply(&self, _: &str, _: &[Tool], history: &[Message]) -> FakeReply {
            self.seen.borrow_mut().push(history.to_vec());
            self.replies
                .borrow_mut()
                .pop_front()
                .expect("the agent made too many AI calls")
        }
    }

    fn agent(replies: Vec<FakeReply>) -> Agent<FakeAi> {
        let model = FakeAi {
            replies: RefCell::new(replies.into()),
            seen: RefCell::default(),
        };
        Agent::new(model, fake_projects())
    }

    fn says(text: &str) -> FakeReply {
        Ok(Reply {
            raw: json!({ "text": text }),
            text: text.to_string(),
            tool_calls: vec![],
        })
    }

    fn call(args: Value) -> ToolCall {
        ToolCall {
            id: Some("call-1".to_string()),
            name: "search_projects".to_string(),
            args,
        }
    }

    fn searches(args: Value) -> FakeReply {
        Ok(Reply {
            raw: raw_search(),
            text: String::new(),
            tool_calls: vec![call(args)],
        })
    }

    fn raw_search() -> Value {
        json!({ "thoughtSignature": "sample-signature" })
    }

    /// The tool output the AI was shown at the end of its nth call (from 0).
    fn tool_output(agent: &Agent<FakeAi>, nth: usize) -> Value {
        match agent.model.seen.borrow()[nth].last() {
            Some(Message::ToolResults(results)) => results[0].output.clone(),
            other => panic!("expected tool results, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn normal_search_sends_the_match_back_to_the_ai() {
        let mut agent = agent(vec![
            searches(json!({ "area": "Baner", "bhk": 2, "max_price_lakh": 90 })),
            says("Demo Green Heights is Rs 85 lakh."),
        ]);

        let answer = agent.handle("2 BHK in Baner under 90 lakh").await;

        assert_eq!(answer, Ok("Demo Green Heights is Rs 85 lakh.".to_string()));
        // The AI's own response goes back unchanged, then the matching tool result.
        let expected = [
            Message::User("2 BHK in Baner under 90 lakh".to_string()),
            Message::Assistant(raw_search()),
            Message::ToolResults(vec![ToolResult {
                id: Some("call-1".to_string()),
                name: "search_projects".to_string(),
                output: json!({ "matches": [
                    { "name": "Demo Green Heights", "area": "Baner", "bhk": 2, "price_lakh": 85 }
                ] }),
            }]),
        ];
        assert_eq!(agent.model.seen.borrow()[1], expected);
    }

    #[tokio::test]
    async fn no_match_sends_an_empty_list() {
        let mut agent = agent(vec![
            searches(json!({ "area": "Wakad", "bhk": 3, "max_price_lakh": 90 })),
            says("Nothing matches. Can you change the budget or area?"),
        ]);

        agent.handle("3 BHK in Wakad under 90 lakh").await.unwrap();

        assert_eq!(tool_output(&agent, 1), json!({ "matches": [] }));
    }

    #[tokio::test]
    async fn wrong_inputs_go_back_as_an_error_the_ai_can_fix() {
        let mut agent = agent(vec![
            searches(json!({ "area": "Baner", "bhk": "two", "max_price_lakh": 90 })),
            searches(json!({ "area": "Baner", "bhk": 2, "max_price_lakh": 90 })),
            says("Found one."),
        ]);

        let answer = agent.handle("two BHK in Baner, 90 lakh").await;

        assert_eq!(answer, Ok("Found one.".to_string()));
        assert_eq!(
            tool_output(&agent, 1),
            json!({ "error": "bhk must be a whole number from 1 to 10." })
        );
        assert_eq!(
            tool_output(&agent, 2)["matches"][0]["name"],
            "Demo Green Heights"
        );
    }

    #[tokio::test]
    async fn stops_politely_after_five_ai_calls() {
        let search = || searches(json!({ "area": "Baner", "bhk": 2, "max_price_lakh": 90 }));
        let mut agent = agent((0..5).map(|_| search()).collect());

        let answer = agent.handle("2 BHK in Baner").await;

        assert_eq!(answer, Ok(LIMIT_MESSAGE.to_string()));
        assert_eq!(agent.model.seen.borrow().len(), 5);
        assert_eq!(agent.history, [Message::User("2 BHK in Baner".to_string())]);
    }

    #[tokio::test]
    async fn remembers_earlier_messages() {
        let mut agent = agent(vec![says("What is your budget?"), says("Thanks!")]);

        agent.handle("2 BHK in Baner").await.unwrap();
        agent.handle("90 lakh").await.unwrap();

        let expected = [
            Message::User("2 BHK in Baner".to_string()),
            Message::Assistant(json!({ "text": "What is your budget?" })),
            Message::User("90 lakh".to_string()),
        ];
        assert_eq!(agent.model.seen.borrow()[1], expected);
    }

    #[tokio::test]
    async fn an_ai_error_leaves_the_earlier_chat_usable() {
        let mut agent = agent(vec![
            says("Hello!"),
            searches(json!({ "area": "Baner", "bhk": 2, "max_price_lakh": 90 })),
            Err(LlmError::Busy),
        ]);

        agent.handle("Hi").await.unwrap();
        let answer = agent.handle("2 BHK in Baner, 90 lakh").await;

        assert_eq!(answer, Err(LlmError::Busy));
        assert_eq!(agent.history.len(), 2); // only "Hi" and "Hello!"
    }

    #[test]
    fn bad_inputs_are_rejected() {
        let bad = [
            json!({}),
            json!({ "area": " ", "bhk": 2, "max_price_lakh": 90 }),
            json!({ "area": "Baner", "max_price_lakh": 90 }),
            json!({ "area": "Baner", "bhk": 0, "max_price_lakh": 90 }),
            json!({ "area": "Baner", "bhk": 2.5, "max_price_lakh": 90 }),
            json!({ "area": "Baner", "bhk": 2 }),
            json!({ "area": "Baner", "bhk": 2, "max_price_lakh": -90 }),
            json!({ "area": "Baner", "bhk": 2, "max_price_lakh": 9_000_000 }),
        ];

        for args in bad {
            assert!(SearchInput::parse(&args).is_err(), "accepted {args}");
        }
        let good = json!({ "area": "Baner", "bhk": 2.0, "max_price_lakh": 90 });
        assert!(SearchInput::parse(&good).is_ok());
    }

    #[test]
    fn unknown_tools_are_rejected() {
        let mut unknown = call(json!({}));
        unknown.name = "delete_everything".to_string();

        let result = run_tool(unknown, &fake_projects());

        assert!(result.output["error"].is_string());
    }

    #[test]
    fn log_line_shows_inputs_and_result() {
        let call = call(json!({ "area": "Baner", "bhk": 2, "max_price_lakh": 90 }));
        let start = "[tool] search_projects(Baner, 2, 90) ->";
        let one = fake_projects()[..1].to_vec();

        assert_eq!(log_line(&call, &Ok(one)), format!("{start} 1 match"));
        assert_eq!(log_line(&call, &Ok(vec![])), format!("{start} 0 matches"));
        assert_eq!(
            log_line(&call, &Err("bad".to_string())),
            format!("{start} error: bad")
        );
    }
}
