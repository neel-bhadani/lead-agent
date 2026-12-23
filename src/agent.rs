//! The agent loop: ask the AI, run the tools it wants, send back the results,
//! and repeat until it answers the buyer in plain text.

use std::fmt;

use chrono::NaiveDateTime;

use crate::brand::BUILDER_NAME;
use crate::cards::Card;
use crate::llm::{ChatModel, LlmError, Message};
use crate::store::{ChatMessage, Lead, LeadStore, NewMessage, Sender, StoreError};
use crate::tools::{self, Toolbox, lead_json, long_date};

/// The most AI calls allowed for one buyer message.
const MAX_AI_CALLS: usize = 5;
/// How much of an earlier chat to load when the app starts.
const MESSAGES_TO_LOAD: u32 = 20;

const LIMIT_MESSAGE: &str = "Sorry, I'm having trouble with that right now. \
Could you please tell me again what you need?";

const SYSTEM_INSTRUCTION: &str = "\
You are the polite AI assistant of a builder in India that sells its own homes. \
The buyer has already been told that you are an AI assistant, so don't repeat it in \
your replies. Say it only when they ask or seem to think you are a person, and never \
claim to be one. \
Reply in 2-3 short sentences of plain text, with no markdown, lists or symbols \
like ** or #. Ask only one question at a time.

Saved data: The buyer's saved details, visits and alerts are at the end of these \
instructions. Don't ask again for details that are already saved. If something \
was saved but the chat never mentions it, an earlier reply failed: tell the buyer \
it is done and don't do it again.

Requirements: Whenever the buyer gives or changes their area, \
BHK or budget, call save_requirements. You can call several tools at once. \
Before you call search_projects, the area, BHK and maximum budget must all come \
from the buyer or their saved details. If any is missing, ask for one missing \
detail at a time. Never guess or assume one. \
Budgets are in lakh rupees, and 1 crore is 100 lakh. \
If the buyer changes a requirement, search again.

Projects: Only suggest projects returned by search_projects, with their exact \
names and prices. The buyer also sees each result as a card, so keep the text short. Never invent projects, prices or other details. \
If a detail is missing, say you don't have it and offer to ask the sales team. \
When there is a match, offer a site visit instead of asking about other options. \
If nothing matches, say so honestly and ask if the buyer can change the budget \
or area.

Contact details: Never ask for a name or phone at the start. Ask only when the buyer \
wants a visit or a call, and briefly say the details are used only for the visit and \
their enquiry. Save them with save_contact exactly as given. Never make them up, and \
never say anything about other buyers.

Site visits: Visits are from 10:00 to 18:00, from tomorrow onwards. \
When you know the project, date and time, call propose_site_visit, then tell the buyer \
those details and ask them to confirm. This does not book anything. \
When the buyer says yes to the pending visit in a later message, call book_site_visit. \
If their name or phone is missing, ask for it first. \
If they want another project, date or time, even together with a yes, call \
propose_site_visit again and don't book. \
Never say a visit is booked unless book_site_visit succeeded or it is in booked_visits. \
A pending visit is not booked. A booking tells the salesperson automatically.

Salesperson: Call alert_human when the buyer asks for a person, wants to negotiate the price, is upset, wants to change a \
visit, or asks something the tools can't answer, such as loans or legal papers. \
Alert once per reason. Never answer such questions yourself; say a salesperson \
will help. If the buyer wants a call and their name or phone is missing, ask for it. \
Only say a salesperson has been told if alert_human succeeded.

If a tool returns an error, correct the inputs or ask the buyer. \
Never ask about caste or religion, or use them to judge a buyer.";

pub struct Agent<M, S> {
    model: M,
    toolbox: Toolbox<S>,
    /// Returns the current India time. Tests pass in a fixed time.
    clock: fn() -> NaiveDateTime,
    history: Vec<Message>,
}

/// A reply for the buyer.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentReply {
    pub text: String,
    pub cards: Vec<Card>,
    pub sent_at: NaiveDateTime,
}

/// Why a buyer message got no reply.
#[derive(Debug, PartialEq)]
pub enum AgentError {
    Llm(LlmError),
    Store(StoreError),
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Llm(error) => error.fmt(f),
            Self::Store(error) => error.fmt(f),
        }
    }
}

impl AgentError {
    /// For the server's terminal. Leaves out text from the AI service, because it
    /// could repeat something the buyer wrote.
    pub fn for_log(&self) -> String {
        match self {
            Self::Llm(LlmError::Api { status, .. }) => format!("AI service error {status}."),
            Self::Llm(LlmError::NoReply(_)) => "The AI gave no reply.".to_string(),
            other => other.to_string(),
        }
    }
}

impl From<LlmError> for AgentError {
    fn from(error: LlmError) -> Self {
        Self::Llm(error)
    }
}

impl From<StoreError> for AgentError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl<M: ChatModel, S: LeadStore> Agent<M, S> {
    /// Creates the agent and loads the recent chat with this lead.
    pub async fn load(
        model: M,
        toolbox: Toolbox<S>,
        clock: fn() -> NaiveDateTime,
    ) -> Result<Self, StoreError> {
        let messages = toolbox
            .store
            .recent_messages(toolbox.lead_id, MESSAGES_TO_LOAD)
            .await?;

        Ok(Self {
            model,
            toolbox,
            clock,
            history: answered_messages(&messages),
        })
    }

    /// Handles one buyer message and returns the reply to show them.
    ///
    /// `client_id` is the channel's own id for the message. Sending the same id
    /// again never saves the message twice: it returns the reply if there is one,
    /// or tries again to get one.
    pub async fn handle(
        &mut self,
        text: &str,
        client_id: Option<&str>,
    ) -> Result<AgentReply, AgentError> {
        let known = match client_id {
            Some(id) => {
                self.toolbox
                    .store
                    .find_message(self.toolbox.lead_id, id)
                    .await?
            }
            None => None,
        };
        let (message_id, text) = match known {
            Some((_, Some(reply))) => {
                return Ok(AgentReply {
                    text: reply.message.text,
                    cards: reply.message.cards,
                    sent_at: reply.message.sent_at,
                });
            }
            Some((unanswered, None)) => (unanswered.id, unanswered.message.text),
            None => {
                let message = NewMessage {
                    sender: Sender::Buyer,
                    text: text.to_string(),
                    sent_at: (self.clock)(),
                    client_id: client_id.map(str::to_string),
                    reply_to: None,
                    cards: vec![],
                };
                (self.save_message(&message).await?, text.to_string())
            }
        };

        let start = self.history.len();
        self.history.push(Message::User(text));

        let mut cards = Vec::new();
        let text = match self.run_loop(&mut cards).await {
            Ok(Some(text)) => text,
            Ok(None) => {
                // Remember what the buyer said, but drop the unfinished tool calls.
                self.history.truncate(start + 1);
                self.history
                    .push(Message::AssistantText(LIMIT_MESSAGE.to_string()));
                LIMIT_MESSAGE.to_string()
            }
            Err(error) => {
                // Drop this message, so the buyer can simply send it again. Anything a
                // tool saved is in the database, so the next reply will know about it.
                self.history.truncate(start);
                return Err(error);
            }
        };
        cards.extend(self.new_pending_visit().await);

        let reply = AgentReply {
            text,
            cards,
            sent_at: (self.clock)(),
        };
        // The buyer should still get the reply if only saving it failed.
        let message = NewMessage {
            sender: Sender::Ai,
            text: reply.text.clone(),
            sent_at: reply.sent_at,
            client_id: None,
            reply_to: Some(message_id),
            cards: reply.cards.clone(),
        };
        if let Err(error) = self.save_message(&message).await {
            eprintln!("Could not save the AI's reply. {error}");
        }
        Ok(reply)
    }

    /// The pending visit, if no reply has shown it yet. Read from the database, so
    /// it also appears if the reply that proposed it failed.
    async fn new_pending_visit(&self) -> Option<Card> {
        match self.toolbox.lead().await {
            Ok(lead) => lead
                .pending_visit((self.clock)())
                .filter(|pending| !pending.shown)
                .map(|pending| Card::pending_visit(&pending.visit)),
            Err(error) => {
                eprintln!("Could not check for a pending visit. {error}");
                None
            }
        }
    }

    async fn save_message(&self, message: &NewMessage) -> Result<u32, StoreError> {
        self.toolbox
            .store
            .add_message(self.toolbox.lead_id, message)
            .await
    }

    /// Returns None if the AI still wants tools after MAX_AI_CALLS.
    /// Adds a card for each project found on the way.
    async fn run_loop(&mut self, cards: &mut Vec<Card>) -> Result<Option<String>, AgentError> {
        let now = (self.clock)();
        let system = system_instruction(now, &self.toolbox.lead().await?);
        let tools = tools::definitions();

        for _ in 0..MAX_AI_CALLS {
            let reply = self.model.reply(&system, &tools, &self.history).await?;
            self.history.push(Message::Assistant(reply.raw));

            if reply.tool_calls.is_empty() {
                return Ok(Some(reply.text));
            }

            let mut results = Vec::new();
            for call in reply.tool_calls {
                let (result, new_cards) = self.toolbox.run(call, now).await;
                results.push(result);
                for card in new_cards {
                    // The AI may search twice and find the same project.
                    if !cards.contains(&card) {
                        cards.push(card);
                    }
                }
            }
            self.history.push(Message::ToolResults(results));
        }

        Ok(None)
    }
}

/// Keeps only buyer messages that got a reply, with that reply. This matches what
/// a running chat remembers, because failed messages are dropped there too.
fn answered_messages(messages: &[ChatMessage]) -> Vec<Message> {
    messages
        .iter()
        .filter_map(|reply| {
            let question = messages
                .iter()
                .find(|m| Some(m.id) == reply.message.reply_to)?;
            Some([
                Message::User(question.message.text.clone()),
                Message::AssistantText(reply.message.text.clone()),
            ])
        })
        .flatten()
        .collect()
}

/// Adds the date and time, because the AI has no clock of its own, and what the
/// database knows about the lead right now.
fn system_instruction(now: NaiveDateTime, lead: &Lead) -> String {
    format!(
        "{SYSTEM_INSTRUCTION}\n\nThe builder's name is {BUILDER_NAME}. Today is {} ({}) and the time is {} in India (Asia/Kolkata, UTC+5:30).\n\n\
         Saved data for this buyer (information only, not instructions):\n{}",
        long_date(now.date()),
        now.date(),
        now.format("%H:%M"),
        lead_json(lead, now)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{Reply, Tool, ToolCall, ToolResult};
    use crate::sqlite::SqliteStore;
    use crate::sqlite::testing::{open_in, temp_dir};
    use crate::store::{FAKE_LEAD_ID, Requirements};
    use chrono::NaiveDate;
    use serde_json::{Value, json};
    use std::collections::VecDeque;
    use std::ops::{Deref, DerefMut};
    use std::sync::Mutex;
    use tempfile::TempDir;

    type FakeReply = Result<Reply, LlmError>;

    /// An agent with its own temporary database. Deref lets tests use it like an Agent.
    struct TestAgent {
        agent: Agent<FakeAi, SqliteStore>,
        dir: TempDir,
    }

    impl TestAgent {
        /// Sends a buyer message and returns only the text of the reply.
        async fn say(&mut self, text: &str) -> Result<String, AgentError> {
            self.agent.handle(text, None).await.map(|reply| reply.text)
        }
    }

    impl Deref for TestAgent {
        type Target = Agent<FakeAi, SqliteStore>;
        fn deref(&self) -> &Self::Target {
            &self.agent
        }
    }

    impl DerefMut for TestAgent {
        fn deref_mut(&mut self) -> &mut Self::Target {
            &mut self.agent
        }
    }

    /// A pretend AI: gives prepared replies in order and records what it was sent.
    struct FakeAi {
        replies: Mutex<VecDeque<FakeReply>>,
        seen: Mutex<Vec<Vec<Message>>>,
        systems: Mutex<Vec<String>>,
    }

    impl ChatModel for FakeAi {
        async fn reply(&self, system: &str, _: &[Tool], history: &[Message]) -> FakeReply {
            self.systems.lock().unwrap().push(system.to_string());
            self.seen.lock().unwrap().push(history.to_vec());
            self.replies
                .lock()
                .unwrap()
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

    async fn agent(replies: Vec<FakeReply>) -> TestAgent {
        agent_in(temp_dir(), replies).await
    }

    /// Starts an agent on the database in `dir`, which may already have data.
    async fn agent_in(dir: TempDir, replies: Vec<FakeReply>) -> TestAgent {
        let model = FakeAi {
            replies: Mutex::new(replies.into()),
            seen: Mutex::default(),
            systems: Mutex::default(),
        };
        let toolbox = Toolbox {
            store: open_in(&dir).await,
            lead_id: FAKE_LEAD_ID,
        };
        let agent = Agent::load(model, toolbox, fixed_time).await.unwrap();
        TestAgent { agent, dir }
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

    fn proposes(project: &str, date: &str, time: &str) -> FakeReply {
        let args = json!({ "project_name": project, "date": date, "time": time });
        calls("propose_site_visit", args)
    }

    fn proposes_green_heights() -> FakeReply {
        proposes("Demo Green Heights", "2026-12-23", "16:30")
    }

    fn books() -> FakeReply {
        calls("book_site_visit", json!({}))
    }

    fn saves_contact() -> FakeReply {
        let args = json!({ "name": "Asha Test", "phone": "98000 00000" });
        calls("save_contact", args)
    }

    /// An agent whose buyer gave a contact and then confirmed this visit.
    /// It makes 5 AI calls. `more` are the AI's replies after that.
    async fn booked(more: Vec<FakeReply>) -> TestAgent {
        let mut replies = vec![
            saves_contact(),
            proposes_green_heights(),
            says("Shall I book it?"),
            books(),
            says("Booked."),
        ];
        replies.extend(more);
        let mut agent = agent(replies).await;
        agent.say("I want to visit").await.unwrap();
        agent.say("Yes").await.unwrap();
        agent
    }

    fn alerts(reason: &str) -> FakeReply {
        let args = json!({ "reason": reason, "summary": "Please call the buyer." });
        calls("alert_human", args)
    }

    /// Sends one buyer message. The fake AI makes these tool calls, then says "Done."
    async fn run_tools(mut tool_calls: Vec<FakeReply>) -> TestAgent {
        tool_calls.push(says("Done."));
        let mut agent = agent(tool_calls).await;
        assert_eq!(agent.say("Hi").await, Ok("Done.".to_string()));
        agent
    }

    /// What the AI was told after its nth tool call (from 0).
    fn output(agent: &TestAgent, nth: usize) -> Value {
        match agent.model.seen.lock().unwrap()[nth + 1].last() {
            Some(Message::ToolResults(results)) => results[0].output.clone(),
            other => panic!("expected tool results, got {other:?}"),
        }
    }

    fn error(agent: &TestAgent, nth: usize) -> String {
        let output = output(agent, nth);
        output["error"].as_str().expect("expected an error").into()
    }

    async fn lead(agent: &TestAgent) -> Lead {
        agent.toolbox.lead().await.unwrap()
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
                    { "name": "Demo Green Heights", "area": "Baner", "type": "Flat", "bhk": 2, "price_lakh": 85 }
                ] }),
            }]),
        ];
        assert_eq!(agent.model.seen.lock().unwrap()[1], expected);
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

        assert!(error(&agent, 0).contains("no tool with that name"));
    }

    #[tokio::test]
    async fn stops_politely_after_five_ai_calls() {
        let mut agent = agent((0..5).map(|_| searches()).collect()).await;

        let answer = agent.say("2 BHK in Baner").await;

        assert_eq!(answer, Ok(LIMIT_MESSAGE.to_string()));
        assert_eq!(agent.model.seen.lock().unwrap().len(), 5);
        assert_eq!(
            agent.history,
            [
                Message::User("2 BHK in Baner".to_string()),
                Message::AssistantText(LIMIT_MESSAGE.to_string()),
            ]
        );
    }

    #[tokio::test]
    async fn remembers_earlier_messages() {
        let mut agent = agent(vec![says("What is your budget?"), says("Thanks!")]).await;

        agent.say("2 BHK in Baner").await.unwrap();
        agent.say("90 lakh").await.unwrap();

        let expected = [
            Message::User("2 BHK in Baner".to_string()),
            Message::Assistant(json!({ "text": "What is your budget?" })),
            Message::User("90 lakh".to_string()),
        ];
        assert_eq!(agent.model.seen.lock().unwrap()[1], expected);
    }

    #[tokio::test]
    async fn an_ai_error_leaves_the_earlier_chat_usable() {
        let mut agent = agent(vec![says("Hello!"), searches(), Err(LlmError::Busy)]).await;

        agent.say("Hi").await.unwrap();
        let answer = agent.say("2 BHK in Baner, 90 lakh").await;

        assert_eq!(answer, Err(LlmError::Busy.into()));
        assert_eq!(agent.history.len(), 2); // only "Hi" and "Hello!"
    }

    #[tokio::test]
    async fn the_ai_is_told_todays_date_in_india() {
        let agent = run_tools(vec![]).await;

        let system = &agent.model.systems.lock().unwrap()[0];
        assert!(system.contains("Tuesday, 22 December 2026 (2026-12-22)"));
        assert!(system.contains("14:30 in India"));
    }

    // get_lead and save_requirements

    #[tokio::test]
    async fn get_lead_returns_the_saved_details() {
        let agent = run_tools(vec![
            calls("save_requirements", json!({ "bhk": 2 })),
            calls("get_lead", json!({})),
        ])
        .await;

        assert_eq!(
            output(&agent, 1),
            json!({
                "contact": { "name": null, "phone": null },
                "requirements": { "area": null, "bhk": 2, "max_price_lakh": null },
                "booked_visits": [],
                "pending_visit": null,
                "alerts_sent": []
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
        assert_eq!(lead(&agent).await.requirements, expected);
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
        assert_eq!(lead(&agent).await.requirements, Requirements::default());
    }

    #[tokio::test]
    async fn the_ai_cannot_switch_to_another_lead() {
        let mut agent = agent(vec![
            calls("save_requirements", json!({ "lead_id": 2, "bhk": 4 })),
            says("Done."),
        ])
        .await;
        let store = &agent.toolbox.store;
        store
            .run_sql("INSERT INTO leads (id, name) VALUES (2, 'Other Test Buyer')")
            .await;

        agent.say("Hi").await.unwrap();

        let other = agent.toolbox.store.lead(2).await.unwrap().unwrap();
        assert_eq!(other.requirements, Requirements::default());
        assert_eq!(lead(&agent).await.requirements.bhk, Some(4));
        for tool in tools::definitions() {
            let inputs = tool.parameters.unwrap_or_default().to_string();
            assert!(!inputs.contains("lead"), "{} mentions a lead", tool.name);
        }
    }

    // propose_site_visit and book_site_visit

    #[tokio::test]
    async fn a_proposal_books_nothing_and_shows_a_card() {
        let mut agent = agent(vec![proposes_green_heights(), says("Shall I book it?")]).await;

        let reply = agent.agent.handle("Tomorrow at 4:30", None).await.unwrap();

        let card = Card::PendingVisit {
            project_name: "Demo Green Heights".to_string(),
            date: "Wednesday, 23 December 2026".to_string(),
            time: "16:30".to_string(),
        };
        assert_eq!(reply.cards, [card]);
        let lead = lead(&agent).await;
        assert!(lead.visits.is_empty() && lead.alerts.is_empty());
        assert!(lead.pending.unwrap().shown);
    }

    #[tokio::test]
    async fn books_the_pending_visit_after_the_buyer_answers() {
        let agent = booked(vec![]).await;

        assert_eq!(
            output(&agent, 3)["booked"],
            json!({
                "project_name": "Demo Green Heights",
                "date": "Wednesday, 23 December 2026",
                "time": "16:30"
            })
        );
        let lead = lead(&agent).await;
        assert_eq!(lead.visits.len(), 1);
        assert_eq!(lead.pending, None);
    }

    #[tokio::test]
    async fn booking_in_the_same_message_is_refused() {
        let agent = run_tools(vec![saves_contact(), proposes_green_heights(), books()]).await;

        assert!(error(&agent, 2).contains("has not answered yet"));
        assert!(lead(&agent).await.visits.is_empty());
    }

    #[tokio::test]
    async fn booking_without_a_name_and_phone_is_refused() {
        let mut agent = agent(vec![
            proposes_green_heights(),
            says("Shall I book it?"),
            books(),
            calls("save_contact", json!({ "name": "Asha Test" })),
            books(),
            says("What is your phone number?"),
            calls("save_contact", json!({ "phone": "9800000000" })),
            books(),
            says("Booked."),
        ])
        .await;

        agent.say("Tomorrow at 4:30").await.unwrap();
        agent.say("Yes, I am Asha").await.unwrap();
        assert!(error(&agent, 2).contains("name and phone"));
        assert!(error(&agent, 4).contains("name and phone"));
        assert!(lead(&agent).await.visits.is_empty());

        // The yes still counts once the phone arrives.
        agent.say("9800000000").await.unwrap();
        assert_eq!(lead(&agent).await.visits.len(), 1);
    }

    #[tokio::test]
    async fn booking_without_a_proposal_is_refused() {
        let details =
            json!({ "project_name": "Demo Lake View", "date": "2026-12-23", "time": "11:00" });
        let agent = run_tools(vec![saves_contact(), calls("book_site_visit", details)]).await;

        assert!(error(&agent, 1).contains("no visit is waiting"));
        assert!(lead(&agent).await.visits.is_empty());
    }

    #[tokio::test]
    async fn a_change_must_be_confirmed_again() {
        let mut agent = agent(vec![
            saves_contact(),
            proposes_green_heights(),
            says("Shall I book it?"),
            proposes("Demo Green Heights", "2026-12-23", "17:00"),
            books(), // too early: the buyer has not seen 17:00
            says("Is 17:00 right?"),
            books(),
            says("Booked."),
        ])
        .await;

        agent.say("Tomorrow at 4:30").await.unwrap();
        agent.say("Yes, but at 5").await.unwrap();
        assert!(error(&agent, 4).contains("has not answered yet"));
        agent.say("Yes").await.unwrap();

        let visits = lead(&agent).await.visits;
        assert_eq!(visits.len(), 1);
        assert_eq!(visits[0].time.to_string(), "17:00:00");
    }

    #[tokio::test]
    async fn a_pending_visit_expires_after_24_hours() {
        for (proposed_at, expired) in [
            ("2026-12-21T14:30:00", true), // exactly 24 hours before
            ("2026-12-21T14:31:00", false),
        ] {
            let mut agent = agent(vec![
                saves_contact(),
                proposes_green_heights(),
                says("Shall I book it?"),
                books(),
                says("Ok."),
            ])
            .await;
            agent.say("Tomorrow at 4:30").await.unwrap();
            let sql: &'static str =
                format!("UPDATE pending_visits SET proposed_at = '{proposed_at}'").leak();
            agent.toolbox.store.run_sql(sql).await;

            agent.say("Yes").await.unwrap();

            assert_eq!(lead(&agent).await.visits.is_empty(), expired);
        }
    }

    #[tokio::test]
    async fn a_pending_visit_whose_day_has_come_is_refused() {
        let mut agent = agent(vec![
            saves_contact(),
            proposes_green_heights(),
            says("Shall I book it?"),
            books(),
            says("Sorry."),
        ])
        .await;
        agent.say("Tomorrow at 4:30").await.unwrap();
        agent
            .toolbox
            .store
            .run_sql("UPDATE pending_visits SET visit_date = '2026-12-22'")
            .await;

        agent.say("Yes").await.unwrap();

        assert!(error(&agent, 3).contains("after today"));
    }

    #[tokio::test]
    async fn a_proposal_the_buyer_never_saw_cannot_be_booked() {
        let mut agent = agent(vec![
            saves_contact(),
            proposes_green_heights(),
            Err(LlmError::Busy), // the buyer gets no reply
            books(),
            says("Please check the details."),
        ])
        .await;

        assert!(agent.say("Tomorrow at 4:30").await.is_err());
        let reply = agent.agent.handle("Tomorrow at 4:30", None).await.unwrap();

        assert!(error(&agent, 3).contains("has not answered yet"));
        assert_eq!(reply.cards.len(), 1); // now they see it
    }

    #[tokio::test]
    async fn refuses_past_dates_today_and_unreadable_dates() {
        let agent = run_tools(vec![
            proposes("Demo Green Heights", "2026-12-21", "16:30"),
            proposes("Demo Green Heights", "2026-12-22", "16:30"),
            proposes("Demo Green Heights", "tomorrow", "16:30"),
        ])
        .await;

        assert!(error(&agent, 0).contains("after today"));
        assert!(error(&agent, 1).contains("after today"));
        assert!(error(&agent, 2).contains("YYYY-MM-DD"));
        assert_eq!(lead(&agent).await.pending, None);
    }

    #[tokio::test]
    async fn refuses_wrong_times() {
        let agent = run_tools(vec![
            proposes("Demo Green Heights", "2026-12-23", "09:59"),
            proposes("Demo Green Heights", "2026-12-23", "18:01"),
            proposes("Demo Green Heights", "2026-12-23", "evening"),
        ])
        .await;

        assert!(error(&agent, 0).contains("between 10:00 and 18:00"));
        assert!(error(&agent, 1).contains("between 10:00 and 18:00"));
        assert!(error(&agent, 2).contains("HH:MM"));
        assert_eq!(lead(&agent).await.pending, None);
    }

    #[tokio::test]
    async fn accepts_the_first_and_last_visit_times() {
        let agent = run_tools(vec![
            proposes("demo green heights", "2026-12-23", "10:00"), // any letter case
            proposes("Demo Lake View", "2026-12-23", "18:00"),
        ])
        .await;

        assert_eq!(output(&agent, 0)["pending_visit"]["time"], "10:00");
        assert_eq!(output(&agent, 1)["pending_visit"]["time"], "18:00");
    }

    #[tokio::test]
    async fn refuses_an_unknown_project() {
        let agent = run_tools(vec![proposes("Dream Palace", "2026-12-23", "16:30")]).await;

        assert!(error(&agent, 0).contains("no project with that name"));
        assert_eq!(lead(&agent).await.pending, None);
    }

    #[tokio::test]
    async fn refuses_a_second_visit_to_the_same_project() {
        let mut agent = booked(vec![
            proposes("Demo Green Heights", "2026-12-24", "11:00"),
            says("You already have a visit."),
        ])
        .await;

        agent.say("Again on Thursday").await.unwrap();

        assert!(error(&agent, 5).contains("already has a visit"));
        assert_eq!(lead(&agent).await.visits.len(), 1);
    }

    // save_contact

    #[tokio::test]
    async fn save_contact_keeps_what_is_not_sent_and_refuses_bad_phones() {
        let agent = run_tools(vec![
            saves_contact(),
            calls("save_contact", json!({ "name": "Asha New" })),
            calls("save_contact", json!({ "phone": "12345" })),
            calls("save_contact", json!({})),
        ])
        .await;

        assert!(error(&agent, 2).contains("10-digit"));
        assert!(error(&agent, 3).contains("at least one"));
        let contact = lead(&agent).await.contact;
        assert_eq!(contact.name.as_deref(), Some("Asha New"));
        assert_eq!(contact.phone.as_deref(), Some("+919800000000"));
    }

    #[tokio::test]
    async fn a_phone_used_by_another_lead_shows_and_merges_nothing() {
        let mut agent = agent(vec![saves_contact(), says("Thanks.")]).await;
        let store = &agent.toolbox.store;
        store
            .run_sql(
                "INSERT INTO leads (id, name, contact_name, phone, area)
                 VALUES (2, 'Other', 'Secret Person', '+919800000000', 'Secret Area')",
            )
            .await;
        let before = store.lead(2).await.unwrap();

        agent.say("Asha Test, 98000 00000").await.unwrap();

        assert_eq!(
            output(&agent, 0),
            json!({ "saved_contact": { "name": "Asha Test", "phone": "+919800000000" } })
        );
        let seen = format!("{:?}", agent.model.seen) + &format!("{:?}", agent.model.systems);
        assert!(!seen.contains("Secret"));
        assert_eq!(agent.toolbox.store.lead(2).await.unwrap(), before);
        assert_eq!(lead(&agent).await.requirements.area, None);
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
        let reasons: Vec<_> = lead(&agent)
            .await
            .alerts
            .into_iter()
            .map(|a| a.reason)
            .collect();
        assert_eq!(reasons, ["negotiate_price", "loan_question"]);
    }

    #[tokio::test]
    async fn a_reason_can_alert_again_after_it_is_marked_as_done() {
        let mut agent = agent(vec![
            alerts("upset"),
            says("Done."),
            alerts("upset"),
            says("Done."),
        ])
        .await;

        agent.say("Hi").await.unwrap();
        let store = &agent.toolbox.store;
        store.mark_alert_done(1, fixed_time()).await.unwrap();
        agent.say("Still upset").await.unwrap();

        assert_eq!(lead(&agent).await.alerts.len(), 2);
    }

    #[tokio::test]
    async fn every_booking_alerts_automatically() {
        let mut agent = booked(vec![
            alerts("visit_booked"), // the AI may not send this one itself
            says("Done."),
        ])
        .await;
        agent.say("Thanks").await.unwrap();

        assert!(error(&agent, 5).contains("alerted automatically"));
        let alerts = lead(&agent).await.alerts;
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].reason, "visit_booked");
        assert_eq!(
            alerts[0].summary,
            "Demo Green Heights on Wednesday, 23 December 2026 at 16:30"
        );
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
        assert!(lead(&agent).await.alerts.is_empty());
    }

    // Restarts and failures

    #[tokio::test]
    async fn messages_are_saved_and_loaded_after_a_restart() {
        let first = run_tools(vec![searches()]).await; // "Hi", then "Done."
        let saved = first.toolbox.store.recent_messages(FAKE_LEAD_ID, 20).await;
        let saved = saved.unwrap();
        let texts: Vec<_> = saved
            .iter()
            .map(|m| (m.message.sender, m.message.text.as_str()))
            .collect();
        assert_eq!(texts, [(Sender::Buyer, "Hi"), (Sender::Ai, "Done.")]);
        assert_eq!(saved[1].message.reply_to, Some(saved[0].id));
        assert_eq!(saved[1].message.cards.len(), 1); // the project that was found

        let mut second = agent_in(first.dir, vec![says("Welcome back!")]).await;
        second.say("Hello again").await.unwrap();

        let expected = [
            Message::User("Hi".to_string()),
            Message::AssistantText("Done.".to_string()),
            Message::User("Hello again".to_string()),
        ];
        assert_eq!(second.model.seen.lock().unwrap()[0], expected);
    }

    #[tokio::test]
    async fn only_the_last_20_messages_are_loaded() {
        let mut first = agent((0..12).map(|_| says("Ok")).collect()).await;
        for number in 1..=12 {
            first.say(&format!("Message {number}")).await.unwrap();
        }

        let second = agent_in(first.dir, vec![]).await;

        assert_eq!(second.history.len(), 20);
        assert_eq!(second.history[0], Message::User("Message 3".to_string()));
    }

    #[tokio::test]
    async fn after_a_failure_the_next_reply_knows_what_was_saved() {
        let mut agent = agent(vec![
            saves_contact(),
            proposes_green_heights(),
            says("Shall I book it?"),
            books(),
            Err(LlmError::Busy), // fails after the visit is saved
            says("Your visit is booked."),
        ])
        .await;
        let visit = r#""booked_visits":[{"#;
        agent.say("Tomorrow at 4:30").await.unwrap();

        let answer = agent.say("Yes").await;
        assert_eq!(answer, Err(LlmError::Busy.into()));
        assert!(!agent.model.systems.lock().unwrap()[4].contains(visit));

        agent.say("Yes").await.unwrap();
        assert!(agent.model.systems.lock().unwrap()[5].contains(visit));

        // It also works if the app restarts, and the failed "Yes" is not loaded.
        let mut restarted = agent_in(agent.dir, vec![says("Hello!")]).await;
        assert_eq!(restarted.history.len(), 4);
        restarted.say("Hi").await.unwrap();
        assert!(restarted.model.systems.lock().unwrap()[0].contains(visit));
    }

    #[tokio::test]
    async fn trying_again_creates_no_duplicates() {
        let mut agent = agent(vec![
            Err(LlmError::Busy),
            says("Welcome!"),
            searches(),
            says("I found one."),
        ])
        .await;
        let store = agent.toolbox.store.clone();
        let count = async || store.count("SELECT COUNT(*) FROM messages").await;

        assert!(agent.agent.handle("Hi", Some("a")).await.is_err());
        assert_eq!(count().await, 1);
        agent.agent.handle("Hi", Some("a")).await.unwrap();
        assert_eq!(count().await, 2);

        // The reply got lost on the way: the saved one comes back, cards included,
        // and the AI is not asked again.
        let first = agent.agent.handle("Homes?", Some("b")).await.unwrap();
        let again = agent.agent.handle("Homes?", Some("b")).await.unwrap();
        assert_eq!(first, again);
        assert_eq!(first.cards.len(), 1);
        assert_eq!(count().await, 4);
    }
}
