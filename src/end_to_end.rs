//! Both apps together, over real HTTP: a browser, our server, its worker and the fake CRM.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tempfile::TempDir;

use crate::chat::testing::fixed_time;
use crate::connector::testing::access;
use crate::connector::{ConnectionStore, Connector, KeyChange};
use crate::fake_crm::testing::{ALL_UNKNOWN, DOWN, FINE, KEY, ODD_ANSWERS, Running, connection};
use crate::frontend::Frontend;
use crate::llm::{AiStatus, Ask, ChatModel, LlmError, Reply, Spent, ToolCall};
use crate::online::Proxy;
use crate::sqlite::testing::{open_in, temp_dir};
use crate::store::{LeadStore, VisitState};
use crate::web::App;

/// A tool's name and inputs.
type Call = (&'static str, Value);

/// Makes the prepared tool calls in order, one AI call each. Then it says "Done."
#[derive(Clone, Default)]
struct ScriptedAi {
    calls: Arc<Mutex<VecDeque<Option<Call>>>>,
}

impl ChatModel for ScriptedAi {
    fn status(&self) -> AiStatus {
        AiStatus::default()
    }

    async fn reply(&self, _: &Ask<'_>) -> Result<Reply, LlmError> {
        let call = self.calls.lock().unwrap().pop_front().flatten();
        let tool_calls = call.into_iter().map(|(name, args)| ToolCall {
            id: None,
            name: name.to_string(),
            args,
        });
        Ok(Reply {
            raw: json!({}),
            text: "Done.".to_string(),
            tool_calls: tool_calls.collect(),
            spent: Spent::default(),
        })
    }
}

const ASK: &str = "I want a 2 BHK in Baner under 8845000";
const CONTACT: &str = "Asha Test, 9800000000, Thursday at 11 am";

/// Our server with its worker, the fake CRM, and one visitor. Everything between them
/// goes over HTTP.
struct World {
    url: String,
    cookie: String,
    http: reqwest::Client,
    ai: ScriptedAi,
    store: Connector,
    crm: Running,
    _dir: TempDir,
}

impl World {
    async fn start(connected: bool) -> Self {
        let dir = temp_dir();
        let crm = Running::start(&dir, 0).await;
        let ai = ScriptedAi::default();
        let database = open_in(&dir).await.database();
        let app = App::new(
            database,
            ai.clone(),
            access(),
            fixed_time,
            String::new(),
            Proxy::ThisComputer,
            Frontend::default(),
        );
        let store = app.site(1).chat.store.clone();
        if connected {
            let fields = store.custom_fields().await.unwrap();
            store
                .save_connection(
                    &connection(&crm.url, &fields),
                    KeyChange::Replace(KEY.to_string()),
                )
                .await
                .unwrap();
            store.sync_now().await.unwrap();
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/c/demo-homes", listener.local_addr().unwrap());
        let router = crate::web::router(app.clone());
        tokio::spawn(app.work());
        tokio::spawn(async move { axum::serve(listener, router).await });

        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let answer = http
            .post(format!("{url}/session"))
            .header("content-type", "application/json");
        let answer = answer.send().await.unwrap();
        let cookie = answer.headers()["set-cookie"].to_str().unwrap();
        let cookie = cookie.split(';').next().unwrap().to_string();
        Self {
            url,
            cookie,
            http,
            ai,
            store,
            crm,
            _dir: dir,
        }
    }

    /// Sends a buyer message. The AI makes these tool calls and then says "Done."
    async fn say(&self, text: &str, calls: Vec<Call>) -> Value {
        let calls = calls.into_iter().map(Some).chain([None]);
        *self.ai.calls.lock().unwrap() = calls.collect();
        // The channel's ids are UUIDs.
        let id = crate::token::new_token();
        let id = format!(
            "{}-{}-{}-{}-{}",
            &id[..8],
            &id[8..12],
            &id[12..16],
            &id[16..20],
            &id[20..32]
        );
        let answer = self
            .http
            .post(format!("{}/messages", self.url))
            .header("cookie", &self.cookie)
            .header("content-type", "application/json")
            .body(json!({ "id": id, "text": text }).to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), 200);
        serde_json::from_str(&answer.text().await.unwrap()).unwrap()
    }

    /// The buyer's chat up to the visit card. Returns what the Confirm button sends.
    async fn propose(&self, project: &str) -> String {
        let wants = json!({ "area": "Baner", "bhk": 2, "budget": "8845000" });
        let calls = vec![
            ("save_requirements", wants.clone()),
            ("search_projects", wants),
        ];
        let found = self.say(ASK, calls).await;
        assert_eq!(found["reply"]["cards"][0]["name"], project);

        let contact = json!({ "name": "Asha Test", "phone": "9800000000" });
        let visit =
            json!({ "project_name": project, "date_words": "Thursday", "time_words": "11 am" });
        let calls = vec![("save_contact", contact), ("propose_site_visit", visit)];
        let answer = self.say(CONTACT, calls).await;
        assert_eq!(answer["pending"], true);
        let card = &answer["reply"]["cards"][0];
        let part = |name: &str| card[name].as_str().unwrap().to_string();
        let (name, unit) = (part("project_name"), part("unit"));
        let (date, time) = (part("date"), part("time"));
        format!("Yes, please book my visit to {name} ({unit}) on {date} at {time}.")
    }

    /// Clicks Confirm. The AI would only look at the property and then say "Done.", as
    /// in the bug where it said that an open property was gone.
    async fn confirm(&self, text: &str) -> String {
        let look = json!({ "project_name": "Fake Lotus Heights" });
        let answer = self.say(text, vec![("get_project", look)]).await;
        answer["reply"]["text"].as_str().unwrap().to_string()
    }

    async fn visits(&self) -> Vec<VisitState> {
        let lead = self.store.lead(2).await.unwrap().unwrap();
        lead.visits.iter().map(|visit| visit.state).collect()
    }

    /// Contacts, bookings and notices in the CRM.
    async fn in_crm(&self) -> [i64; 3] {
        let crm = &self.crm;
        [
            crm.count("contacts").await,
            crm.count("bookings").await,
            crm.count("notices").await,
        ]
    }

    /// The CRM can't say if the property is available: the visit is only requested.
    /// Once the CRM works again, everything arrives there once.
    async fn check_requested_then_booked(trouble: u8) {
        let world = Self::start(true).await;
        let confirm = world.propose("Fake Lotus Heights").await;
        world.crm.set(trouble);

        let reply = world.confirm(&confirm).await;

        assert!(
            reply.contains("is requested") && reply.contains("not booked yet"),
            "{reply}"
        );
        assert!(!reply.contains("available"));
        assert_eq!(world.visits().await, [VisitState::Requested]);
        assert_eq!(world.in_crm().await[1], 0);

        world.crm.set(FINE);
        world.store.try_again().await.unwrap();
        assert_eq!(world.visits().await, [VisitState::Booked]);
        assert_eq!(world.in_crm().await, [1, 1, 1]);
        assert_eq!(world.store.queue().await, Ok(vec![]));
    }

    /// The CRM clearly says that the property is gone.
    async fn check_gone(sql: &'static str, expected: &str) {
        let world = Self::start(true).await;
        let confirm = world.propose("Fake Lotus Heights").await;
        world.crm.run_sql(sql).await;

        let reply = world.confirm(&confirm).await;

        assert!(
            reply.contains(expected) && reply.contains("not booked"),
            "{reply}"
        );
        assert_eq!(world.visits().await, []);
        assert_eq!(world.in_crm().await[1..], [0, 0]);
    }
}

#[tokio::test]
async fn available_the_visit_and_alert_reach_the_crm_once() {
    let world = World::start(true).await;
    let confirm = world.propose("Fake Lotus Heights").await;

    let reply = world.confirm(&confirm).await;

    let expected = "Your site visit is booked: Fake Lotus Heights (2 BHK Flat) on Thursday, \
         24 December 2026 at 11:00.";
    assert!(reply.starts_with(expected), "{reply}");
    // Another click and another sync add nothing.
    assert_eq!(world.confirm(&confirm).await, reply);
    world.store.sync_now().await.unwrap();
    assert_eq!(world.visits().await, [VisitState::Booked]);
    assert_eq!(world.in_crm().await, [1, 1, 1]);

    // The buyer never said "flat", but chose one.
    let contact = "SELECT wants || ' ' || wants_flat_type || ' ' || max_cost FROM contacts";
    assert_eq!(world.crm.value(contact).await, "Flat 2 8845000");
    let page = world
        .http
        .get(world.crm.url.trim_end_matches("/api"))
        .send()
        .await
        .unwrap();
    let page = page.text().await.unwrap();
    assert!(page.contains("<td>Flat</td><td>2 BHK</td><td>Baner</td><td>8845000</td>"));
    assert!(page.contains("visit_booked"));
}

#[tokio::test]
async fn sold_is_said_to_be_sold() {
    let sql = "UPDATE units SET stage = 'closed' WHERE unit_id = 501";
    World::check_gone(sql, "2 BHK Flat at Fake Lotus Heights is now sold out").await;
}

#[tokio::test]
async fn hidden_is_no_longer_available() {
    let sql = "UPDATE units SET stage = 'blocked' WHERE unit_id = 501";
    World::check_gone(sql, "that property is no longer available").await;
}

#[tokio::test]
async fn missing_is_no_longer_available() {
    let sql = "DELETE FROM units WHERE unit_id = 501";
    World::check_gone(sql, "that property is no longer available").await;
}

#[tokio::test]
async fn a_crm_that_cannot_be_reached_means_requested() {
    World::check_requested_then_booked(DOWN).await;
}

#[tokio::test]
async fn an_unexpected_answer_means_requested() {
    World::check_requested_then_booked(ODD_ANSWERS).await;
}

#[tokio::test]
async fn an_unknown_address_is_not_a_missing_property() {
    World::check_requested_then_booked(ALL_UNKNOWN).await;
}

#[tokio::test]
async fn a_yes_in_the_buyers_own_words_still_works() {
    let world = World::start(true).await;
    world.propose("Fake Lotus Heights").await;

    let answer = world
        .say("haan, kar do", vec![("book_site_visit", json!({}))])
        .await;

    assert_eq!(answer["reply"]["text"], "Done."); // the AI's own words
    assert_eq!(world.visits().await, [VisitState::Booked]);
    assert_eq!(world.in_crm().await, [1, 1, 1]);
}

#[tokio::test]
async fn built_in_mode_books_without_the_crm() {
    let world = World::start(false).await;
    let confirm = world.propose("Demo Green Heights").await;

    let reply = world.confirm(&confirm).await;

    assert!(reply.starts_with("Your site visit is booked: Demo Green Heights"));
    assert_eq!(world.visits().await, [VisitState::Booked]);
    assert_eq!(world.in_crm().await, [0, 0, 0]);
    assert_eq!(world.store.queue().await, Ok(vec![]));
}
