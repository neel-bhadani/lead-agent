//! The agent loop: ask the AI, run the tools it wants, send back the results,
//! and repeat until it answers the buyer in plain text.

use chrono::NaiveDateTime;

use crate::llm::{ChatModel, LlmError, Message};
use crate::store::LeadStore;
use crate::tools::{self, Toolbox, long_date};

/// The most AI calls allowed for one buyer message.
const MAX_AI_CALLS: usize = 5;

const LIMIT_MESSAGE: &str = "Sorry, I'm having trouble with that right now. \
Could you please tell me again what you need?";

const SYSTEM_INSTRUCTION: &str = "\
You are a polite real estate assistant for a small agency in India. \
Reply in 2-3 short sentences of plain text, with no markdown, lists or symbols \
like ** or #. Ask only one question at a time.

Requirements: Call get_lead at the start of the chat and don't ask again for \
details that are already saved. Whenever the buyer gives or changes their area, \
BHK or budget, call save_requirements. You can call several tools at once. \
Before you call search_projects, the area, BHK and maximum budget must all come \
from the buyer or their saved details. If any is missing, ask for one missing \
detail at a time. Never guess or assume one. \
Budgets are in lakh rupees, and 1 crore is 100 lakh. \
If the buyer changes a requirement, search again.

Projects: Only suggest projects returned by search_projects, with their exact \
names and prices. Never invent projects, prices or other details. \
When there is a match, offer a site visit instead of asking about other options. \
If nothing matches, say so honestly and ask if the buyer can change the budget \
or area.

Site visits: Visits are from 10:00 to 18:00, from tomorrow onwards. \
Before booking, repeat the project, date and time and wait for the buyer to say \
yes in their next message. Only then call book_site_visit. \
Never say a visit is booked unless book_site_visit succeeded.

Salesperson: Call alert_human after every successful booking, and when the buyer \
asks for a person, wants to negotiate the price, is upset, wants to change a \
visit, or asks something the tools can't answer, such as loans or legal papers. \
Alert once per reason. Never answer such questions yourself; say a salesperson \
will help. Only say a salesperson has been told if alert_human succeeded.

If a tool returns an error, correct the inputs or ask the buyer. \
Never ask about caste or religion, or use them to judge a buyer.";

pub struct Agent<M, S> {
    model: M,
    toolbox: Toolbox<S>,
    /// Returns the current India time. Tests pass in a fixed time.
    clock: fn() -> NaiveDateTime,
    history: Vec<Message>,
}

impl<M: ChatModel, S: LeadStore> Agent<M, S> {
    pub fn new(model: M, toolbox: Toolbox<S>, clock: fn() -> NaiveDateTime) -> Self {
        Self {
            model,
            toolbox,
            clock,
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
                // Anything a tool already saved stays saved.
                self.history.truncate(start);
                Err(error)
            }
        }
    }

    /// Returns None if the AI still wants tools after MAX_AI_CALLS.
    async fn run_loop(&mut self) -> Result<Option<String>, LlmError> {
        let now = (self.clock)();
        let system = system_instruction(now);
        let tools = tools::definitions();

        for _ in 0..MAX_AI_CALLS {
            let reply = self.model.reply(&system, &tools, &self.history).await?;
            self.history.push(Message::Assistant(reply.raw));

            if reply.tool_calls.is_empty() {
                return Ok(Some(reply.text));
            }

            let results = reply
                .tool_calls
                .into_iter()
                .map(|call| self.toolbox.run(call, now))
                .collect();
            self.history.push(Message::ToolResults(results));
        }

        Ok(None)
    }
}

/// Adds the date and time, because the AI has no clock of its own.
fn system_instruction(now: NaiveDateTime) -> String {
    format!(
        "{SYSTEM_INSTRUCTION}\n\nToday is {} ({}) and the time is {} in India (Asia/Kolkata, UTC+5:30).",
        long_date(now.date()),
        now.date(),
        now.format("%H:%M")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{Reply, Tool, ToolCall, ToolResult};
    use crate::projects::fake_projects;
    use crate::store::{FAKE_LEAD_ID, Lead, MemoryStore, Requirements};
    use chrono::NaiveDate;
    use serde_json::{Value, json};
    use std::cell::RefCell;
    use std::collections::VecDeque;

    type FakeReply = Result<Reply, LlmError>;
    type TestAgent = Agent<FakeAi, MemoryStore>;

    /// A pretend AI: gives prepared replies in order and records what it was sent.
    struct FakeAi {
        replies: RefCell<VecDeque<FakeReply>>,
        seen: RefCell<Vec<Vec<Message>>>,
        systems: RefCell<Vec<String>>,
    }

    impl ChatModel for FakeAi {
        async fn reply(&self, system: &str, _: &[Tool], history: &[Message]) -> FakeReply {
            self.systems.borrow_mut().push(system.to_string());
            self.seen.borrow_mut().push(history.to_vec());
            self.replies
                .borrow_mut()
                .pop_front()
                .expect("the agent made too many AI calls")
        }
    }

    /// In tests it is always Tuesday, 22 December 2026, 14:30.
    fn fixed_time() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 22)
            .unwrap()
            .and_hms_opt(14, 30, 0)
            .unwrap()
    }

    fn agent(replies: Vec<FakeReply>) -> TestAgent {
        let model = FakeAi {
            replies: RefCell::new(replies.into()),
            seen: RefCell::default(),
            systems: RefCell::default(),
        };
        let toolbox = Toolbox::new(MemoryStore::with_fake_lead(), FAKE_LEAD_ID, fake_projects());
        Agent::new(model, toolbox, fixed_time)
    }

    fn says(text: &str) -> FakeReply {
        Ok(Reply {
            raw: json!({ "text": text }),
            text: text.to_string(),
            tool_calls: vec![],
        })
    }

    fn calls(name: &str, args: Value) -> FakeReply {
        Ok(Reply {
            raw: raw_call(),
            text: String::new(),
            tool_calls: vec![ToolCall {
                id: Some("call-1".to_string()),
                name: name.to_string(),
                args,
            }],
        })
    }

    fn raw_call() -> Value {
        json!({ "thoughtSignature": "sample-signature" })
    }

    fn searches() -> FakeReply {
        let args = json!({ "area": "Baner", "bhk": 2, "max_price_lakh": 90 });
        calls("search_projects", args)
    }

    fn books(project: &str, date: &str, time: &str) -> FakeReply {
        let args = json!({ "project_name": project, "date": date, "time": time });
        calls("book_site_visit", args)
    }

    fn alerts(reason: &str) -> FakeReply {
        let args = json!({ "reason": reason, "summary": "Please call the buyer." });
        calls("alert_human", args)
    }

    /// Sends one buyer message. The fake AI makes these tool calls, then says "Done."
    async fn run_tools(mut tool_calls: Vec<FakeReply>) -> TestAgent {
        tool_calls.push(says("Done."));
        let mut agent = agent(tool_calls);
        assert_eq!(agent.handle("Hi").await, Ok("Done.".to_string()));
        agent
    }

    /// What the AI was told after its nth tool call (from 0).
    fn output(agent: &TestAgent, nth: usize) -> Value {
        match agent.model.seen.borrow()[nth + 1].last() {
            Some(Message::ToolResults(results)) => results[0].output.clone(),
            other => panic!("expected tool results, got {other:?}"),
        }
    }

    fn error(agent: &TestAgent, nth: usize) -> String {
        let output = output(agent, nth);
        output["error"].as_str().expect("expected an error").into()
    }

    fn lead(agent: &TestAgent) -> Lead {
        agent.toolbox.store.find(FAKE_LEAD_ID).unwrap()
    }

    // The loop

    #[tokio::test]
    async fn normal_search_sends_the_match_back_to_the_ai() {
        let agent = run_tools(vec![searches()]).await;

        // The AI's own response goes back unchanged, then the matching tool result.
        let expected = [
            Message::User("Hi".to_string()),
            Message::Assistant(raw_call()),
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
        let args = json!({ "area": "Wakad", "bhk": 3, "max_price_lakh": 90 });
        let agent = run_tools(vec![calls("search_projects", args)]).await;

        assert_eq!(output(&agent, 0), json!({ "matches": [] }));
    }

    #[tokio::test]
    async fn wrong_inputs_go_back_as_an_error_the_ai_can_fix() {
        let wrong = json!({ "area": "Baner", "bhk": "two", "max_price_lakh": 90 });
        let agent = run_tools(vec![calls("search_projects", wrong), searches()]).await;

        assert_eq!(error(&agent, 0), "bhk must be a whole number from 1 to 10.");
        assert_eq!(
            output(&agent, 1)["matches"][0]["name"],
            "Demo Green Heights"
        );
    }

    #[tokio::test]
    async fn unknown_tools_are_rejected() {
        let agent = run_tools(vec![calls("delete_everything", json!({}))]).await;

        assert!(error(&agent, 0).contains("no tool called"));
    }

    #[tokio::test]
    async fn stops_politely_after_five_ai_calls() {
        let mut agent = agent((0..5).map(|_| searches()).collect());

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
        let mut agent = agent(vec![says("Hello!"), searches(), Err(LlmError::Busy)]);

        agent.handle("Hi").await.unwrap();
        let answer = agent.handle("2 BHK in Baner, 90 lakh").await;

        assert_eq!(answer, Err(LlmError::Busy));
        assert_eq!(agent.history.len(), 2); // only "Hi" and "Hello!"
    }

    #[tokio::test]
    async fn the_ai_is_told_todays_date_in_india() {
        let agent = run_tools(vec![]).await;

        let system = &agent.model.systems.borrow()[0];
        assert!(system.contains("Tuesday, 22 December 2026 (2026-12-22)"));
        assert!(system.contains("14:30 in India"));
    }

    // get_lead and save_requirements

    #[tokio::test]
    async fn get_lead_returns_the_name_and_saved_details() {
        let agent = run_tools(vec![
            calls("save_requirements", json!({ "bhk": 2 })),
            calls("get_lead", json!({})),
        ])
        .await;

        assert_eq!(
            output(&agent, 1),
            json!({
                "name": "Test Buyer",
                "requirements": { "area": null, "bhk": 2, "max_price_lakh": null },
                "booked_visits": []
            })
        );
    }

    #[tokio::test]
    async fn save_requirements_keeps_details_that_are_not_sent() {
        let agent = run_tools(vec![
            calls("save_requirements", json!({ "area": "Baner", "bhk": 2 })),
            calls(
                "save_requirements",
                json!({ "bhk": 3, "max_price_lakh": 130 }),
            ),
        ])
        .await;

        let expected = Requirements {
            area: Some("Baner".to_string()),
            bhk: Some(3),
            max_price_lakh: Some(130),
        };
        assert_eq!(lead(&agent).requirements, expected);
    }

    #[tokio::test]
    async fn save_requirements_saves_nothing_if_a_field_is_wrong_or_all_are_missing() {
        let agent = run_tools(vec![
            calls("save_requirements", json!({ "area": "Baner", "bhk": 0 })),
            calls("save_requirements", json!({})),
        ])
        .await;

        assert!(error(&agent, 0).contains("bhk"));
        assert!(error(&agent, 1).contains("at least one"));
        assert_eq!(lead(&agent).requirements, Requirements::default());
    }

    #[tokio::test]
    async fn the_ai_cannot_switch_to_another_lead() {
        let mut agent = agent(vec![
            calls("save_requirements", json!({ "lead_id": 2, "bhk": 4 })),
            says("Done."),
        ]);
        let other = Lead {
            id: 2,
            name: "Other Test Buyer".to_string(),
            ..lead(&agent)
        };
        agent.toolbox.store.save(other.clone());

        agent.handle("Hi").await.unwrap();

        assert_eq!(agent.toolbox.store.find(2), Some(other));
        assert_eq!(lead(&agent).requirements.bhk, Some(4));
        for tool in tools::definitions() {
            let inputs = tool.parameters.unwrap_or_default().to_string();
            assert!(!inputs.contains("lead"), "{} mentions a lead", tool.name);
        }
    }

    // book_site_visit

    #[tokio::test]
    async fn books_a_visit() {
        let agent = run_tools(vec![books("demo green heights", "2026-12-23", "16:30")]).await;

        assert_eq!(
            output(&agent, 0)["booked"],
            json!({
                "project_name": "Demo Green Heights",
                "date": "Wednesday, 23 December 2026",
                "time": "16:30"
            })
        );
        assert_eq!(lead(&agent).visits.len(), 1);
    }

    #[tokio::test]
    async fn refuses_past_dates_today_and_unreadable_dates() {
        let agent = run_tools(vec![
            books("Demo Green Heights", "2026-12-21", "16:30"),
            books("Demo Green Heights", "2026-12-22", "16:30"),
            books("Demo Green Heights", "tomorrow", "16:30"),
        ])
        .await;

        assert!(error(&agent, 0).contains("after today"));
        assert!(error(&agent, 1).contains("after today"));
        assert!(error(&agent, 2).contains("YYYY-MM-DD"));
        assert!(lead(&agent).visits.is_empty());
    }

    #[tokio::test]
    async fn refuses_wrong_times() {
        let agent = run_tools(vec![
            books("Demo Green Heights", "2026-12-23", "09:59"),
            books("Demo Green Heights", "2026-12-23", "18:01"),
            books("Demo Green Heights", "2026-12-23", "evening"),
        ])
        .await;

        assert!(error(&agent, 0).contains("between 10:00 and 18:00"));
        assert!(error(&agent, 1).contains("between 10:00 and 18:00"));
        assert!(error(&agent, 2).contains("HH:MM"));
        assert!(lead(&agent).visits.is_empty());
    }

    #[tokio::test]
    async fn accepts_the_first_and_last_visit_times() {
        let agent = run_tools(vec![
            books("Demo Green Heights", "2026-12-23", "10:00"),
            books("Demo Lake View", "2026-12-23", "18:00"),
        ])
        .await;

        assert_eq!(lead(&agent).visits.len(), 2);
    }

    #[tokio::test]
    async fn refuses_an_unknown_project() {
        let agent = run_tools(vec![books("Dream Palace", "2026-12-23", "16:30")]).await;

        assert!(error(&agent, 0).contains("no project called 'Dream Palace'"));
        assert!(lead(&agent).visits.is_empty());
    }

    #[tokio::test]
    async fn refuses_a_duplicate_booking() {
        let agent = run_tools(vec![
            books("Demo Green Heights", "2026-12-23", "16:30"),
            books("Demo Green Heights", "2026-12-23", "16:30"),
            books("Demo Green Heights", "2026-12-24", "11:00"),
        ])
        .await;

        assert!(error(&agent, 1).contains("already has a visit"));
        assert!(error(&agent, 2).contains("already has a visit"));
        assert_eq!(lead(&agent).visits.len(), 1);
    }

    // alert_human

    #[tokio::test]
    async fn alerts_once_per_reason() {
        let agent = run_tools(vec![
            alerts("negotiate_price"),
            alerts("negotiate_price"),
            alerts("loan_question"),
        ])
        .await;

        assert_eq!(
            output(&agent, 1)["status"],
            "The salesperson was already told about this."
        );
        let reasons: Vec<_> = lead(&agent).alerts.into_iter().map(|a| a.reason).collect();
        assert_eq!(reasons, ["negotiate_price", "loan_question"]);
    }

    #[tokio::test]
    async fn alerts_once_for_each_booking() {
        let agent = run_tools(vec![
            alerts("visit_booked"), // nothing is booked yet
            books("Demo Green Heights", "2026-12-23", "16:30"),
            alerts("visit_booked"),
            alerts("visit_booked"), // the same booking again
        ])
        .await;
        assert!(error(&agent, 0).contains("No visit is booked"));
        assert_eq!(lead(&agent).alerts.len(), 1);

        let agent = run_tools(vec![
            books("Demo Green Heights", "2026-12-23", "16:30"),
            alerts("visit_booked"),
            books("Demo Lake View", "2026-12-24", "11:00"),
            alerts("visit_booked"),
        ])
        .await;
        assert_eq!(lead(&agent).alerts.len(), 2);
    }

    #[tokio::test]
    async fn alert_needs_a_known_reason_and_a_summary() {
        let agent = run_tools(vec![
            alerts("bored"),
            calls("alert_human", json!({ "reason": "upset", "summary": " " })),
        ])
        .await;

        assert!(error(&agent, 0).contains("reason must be one of"));
        assert!(error(&agent, 1).contains("summary"));
        assert!(lead(&agent).alerts.is_empty());
    }
}
