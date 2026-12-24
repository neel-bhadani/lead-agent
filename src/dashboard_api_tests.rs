//! Tests for the dashboard's JSON API: every route for an owner, staff, staff with chosen
//! projects, without a login and without the token. The tests with another builder are in
//! isolation.rs.

use axum::http::StatusCode;
use serde_json::{Value, json};

use crate::api_tests::{csrf, json_of, log_in, send, site_with_react};
use crate::sqlite::SqliteStore;
use crate::store::SessionStore;
use crate::users::Role;
use crate::web::testing::{Answer, OWNER, PASSWORD, Site, add_person, site};

const STAFF: &str = "staff@example.com";
const CHOSEN: &str = "chosen@example.com";
const ADMIN: &str = "admin@example.com";

const GETS: [&str; 5] = ["/overview", "/leads", "/leads/2", "/visits", "/alerts"];

/// Every POST with a body that works for an owner.
fn posts() -> [(&'static str, Value); 3] {
    [
        ("/alerts/1/done", json!({})),
        (
            "/leads/2/sale",
            json!({ "unit": "1", "sold_on": "2026-12-22" }),
        ),
        ("/leads/2/sale/undo", json!({ "sale": 1 })),
    ]
}

struct Person<'a> {
    site: &'a Site,
    cookie: String,
    csrf: String,
}

impl<'a> Person<'a> {
    async fn log_in(site: &'a Site, email: &str) -> Self {
        let cookie = log_in(site, email, PASSWORD).await.cookie();
        let csrf = csrf(site, &cookie).await;
        Self { site, cookie, csrf }
    }

    async fn get(&self, path: &str) -> Answer {
        let path = format!("/api/dashboard{path}");
        self.site.get(&path, &self.cookie).await
    }

    /// The page part of an answer that must be good.
    async fn page(&self, path: &str) -> Value {
        let answer = self.get(path).await;
        assert_eq!(answer.status, StatusCode::OK, "{path}");
        json_of(&answer)["page"].take()
    }

    async fn post(&self, path: &str, body: Value) -> Answer {
        let path = format!("/api/dashboard{path}");
        send(self.site, &path, &self.cookie, &self.csrf, body).await
    }
}

/// Now is 22 December 2026, 14:30. Lead 2 has to do with projects 1 and 2, lead 3 only
/// with 2, and lead 4 with none.
async fn site_with_leads() -> Site {
    let site = site().await;
    fill(&site.store).await;
    site
}

async fn fill(store: &SqliteStore) {
    let now = crate::chat::testing::fixed_time();
    add_person(store, Role::Staff, STAFF).await;
    add_person(store, Role::Staff, CHOSEN).await;
    add_person(store, Role::Admin, ADMIN).await;
    for hash in ["a", "b", "c"] {
        let lead = store.start_session(hash, now, true).await;
        lead.unwrap().unwrap();
    }
    for sql in [
        "UPDATE users SET all_projects = 0 WHERE email = 'chosen@example.com'",
        "INSERT INTO user_projects (user_id, project_id, builder_id)
         SELECT id, 1, 1 FROM users WHERE email = 'chosen@example.com'",
        "UPDATE leads SET contact_name = 'Fake Asha', phone = '+919800000002', area = 'Baner',
             bhk = 2 WHERE id = 2",
        "UPDATE leads SET contact_name = 'Fake Three', area = 'Wakad' WHERE id = 3",
        "UPDATE leads SET contact_name = 'Fake Four' WHERE id = 4",
        "INSERT INTO messages (builder_id, lead_id, sender, body, sent_at, client_id)
         VALUES (1, 2, 'buyer', '<b>Hello</b> from two', '2026-12-22T14:00:00', 'm-1'),
             (1, 3, 'buyer', 'Hello from three', '2026-12-22T14:00:00', 'm-2')",
        "INSERT INTO site_visits
             (id, builder_id, lead_id, project_id, unit_id, visit_date, visit_time, state)
         VALUES (1, 1, 2, 1, 1, '2026-12-22', '17:00:00', 'booked'),
             (2, 1, 2, 2, 2, '2026-12-25', '11:00:00', 'requested'),
             (3, 1, 3, 2, 2, '2026-12-22', '16:00:00', 'booked')",
        "INSERT INTO alerts (id, builder_id, lead_id, visit_id, reason, summary, created_at)
         VALUES (1, 1, 2, 1, 'visit_booked', 'About one', '2026-12-22T14:00:00'),
             (2, 1, 2, 2, 'visit_booked', 'About two', '2026-12-22T14:00:00'),
             (3, 1, 4, NULL, 'upset', 'Of lead four', '2026-12-22T14:10:00')",
        "INSERT INTO campaigns (id, builder_id, code, name, source, starts_on, project_id,
             spend_rupees)
         VALUES (1, 1, 'two', 'Ad for two', 'Google', '2026-12-01', 2, 777123)",
        "INSERT INTO lead_campaigns (builder_id, lead_id, first_id, latest_id, latest_at)
         VALUES (1, 2, 1, 1, '2026-12-20')",
    ] {
        store.run_sql(sql).await;
    }
}

fn names(rows: &Value) -> Vec<&str> {
    let rows = rows.as_array().unwrap().iter();
    rows.map(|row| row["name"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn an_owner_gets_every_page() {
    let site = site_with_leads().await;
    let owner = Person::log_in(&site, OWNER).await;

    let answer = json_of(&owner.get("/overview").await);
    let frame = &answer["frame"];
    assert_eq!(frame["brand"], "Demo Homes");
    assert_eq!(
        (&frame["owner"], &frame["connected"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(frame["open_alerts"], 3);
    let page = &answer["page"];
    // Today's visits, the earliest first. A visit on another day is only counted.
    assert_eq!(names(&page["today"]["rows"]), ["Fake Three", "Fake Asha"]);
    assert_eq!(page["today"]["total"], 2);
    assert_eq!(page["upcoming_visits"], 3);
    assert_eq!(page["new_today"], 3);
    assert_eq!(page["alerts"]["rows"][0]["summary"], "Of lead four");
    assert_eq!(names(&page["leads"])[0], "Fake Four");
    assert!(page["usage"]["monthly_leads"].is_number());

    let page = owner.page("/leads").await;
    assert_eq!(page["leads"]["rows"][2]["name"], "Fake Asha");
    assert_eq!(page["leads"]["rows"][2]["campaign"], "Ad for two");
    assert_eq!(page["leads"]["rows"][2]["status"]["label"], "Visit booked");
    assert_eq!(page["areas"], json!(["Baner", "Wakad"]));

    let page = owner.page("/leads/2").await;
    assert_eq!(page["lead"]["phone"], "+919800000002");
    // Text stays text. React shows it, and never as HTML.
    assert_eq!(page["messages"][0]["text"], "<b>Hello</b> from two");
    let visits = page["visits"].as_array().unwrap();
    assert_eq!(visits.len(), 2);
    assert_eq!(visits[1]["not_booked"], "Requested, not booked yet");
    assert_eq!(page["sale"]["current"], Value::Null);
    let missing = owner.get("/leads/99").await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert_eq!(json_of(&missing)["frame"]["brand"], "Demo Homes");

    let page = owner.page("/visits").await;
    assert_eq!(
        page["counts"],
        json!({ "upcoming": 3, "other": 0, "past": 0 })
    );
    let page = owner.page("/alerts").await;
    assert_eq!(page["counts"], json!({ "open": 3, "done": 0 }));
}

#[tokio::test]
async fn staff_get_the_same_leads_but_no_money() {
    let site = site_with_leads().await;
    let staff = Person::log_in(&site, STAFF).await;
    for path in GETS {
        let answer = staff.get(path).await;
        assert_eq!(answer.status, StatusCode::OK, "{path}");
        assert_eq!(json_of(&answer)["frame"]["owner"], false);
        assert!(!answer.body.contains("777123") && !answer.body.contains("spend"));
    }
    for (path, body) in posts() {
        assert_eq!(
            staff.post(path, body).await.status,
            StatusCode::OK,
            "{path}"
        );
    }
}

#[tokio::test]
async fn staff_with_chosen_projects_never_get_the_others() {
    let site = site_with_leads().await;
    let store = &site.store;
    let chosen = Person::log_in(&site, CHOSEN).await;
    let gone = [
        "Demo Sky Towers",
        "About two",
        "Of lead four",
        "Ad for two",
        "Fake Three",
        "Fake Four",
        "Hello from three",
    ];
    let filtered = [
        "/overview?project=2",
        "/leads?project=2",
        "/leads?q=Fake",
        "/visits?project=2",
        "/alerts?project=2",
        "/alerts?show=done",
    ];
    for path in GETS.into_iter().chain(filtered) {
        let answer = chosen.get(path).await;
        assert_eq!(answer.status, StatusCode::OK, "{path}");
        for text in gone {
            assert!(!answer.body.contains(text), "{path} has {text}");
        }
    }
    let frame = json_of(&chosen.get("/leads").await)["frame"].take();
    assert_eq!(frame["open_alerts"], 1);
    for path in ["/leads/3", "/leads/4"] {
        assert_eq!(chosen.get(path).await.status, StatusCode::NOT_FOUND);
    }

    // They can change only what they see.
    for alert in [2, 3] {
        let done = chosen
            .post(&format!("/alerts/{alert}/done"), json!({}))
            .await;
        assert_eq!(done.status, StatusCode::NOT_FOUND);
    }
    let sale = |unit: &str| json!({ "unit": unit, "sold_on": "2026-12-22" });
    let other_lead = chosen.post("/leads/3/sale", sale("1")).await;
    assert_eq!(other_lead.status, StatusCode::NOT_FOUND);
    let other_project = chosen.post("/leads/2/sale", sale("2")).await;
    assert_eq!(other_project.status, StatusCode::UNPROCESSABLE_ENTITY);
    let changed = "SELECT (SELECT COUNT(*) FROM alerts WHERE done_at IS NOT NULL)
         + (SELECT COUNT(*) FROM sales)";
    assert_eq!(store.count(changed).await, 0);

    // A sale in another project: they learn that, but not which, and can't undo it.
    let owner = Person::log_in(&site, OWNER).await;
    owner.post("/leads/2/sale", sale("2")).await;
    let lead = chosen.page("/leads/2").await;
    assert_eq!(lead["sale"]["elsewhere"], true);
    assert_eq!(lead["sale"]["current"], Value::Null);
    let undone = chosen
        .post("/leads/2/sale/undo", json!({ "sale": 1 }))
        .await;
    assert_eq!(json_of(&undone)["undone"], false);
    let sales = "SELECT COUNT(*) FROM sales WHERE undone_at IS NULL";
    assert_eq!(store.count(sales).await, 1);
}

#[tokio::test]
async fn every_route_needs_a_login_and_every_change_the_token() {
    let site = site_with_leads().await;
    let store = &site.store;
    let owner = Person::log_in(&site, OWNER).await;
    let admin = Person::log_in(&site, ADMIN).await;
    for path in GETS {
        for cookie in ["", "__Host-login=1", "__Host-chat-1=1"] {
            let answer = site.get(&format!("/api/dashboard{path}"), cookie).await;
            assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{path}");
            assert_eq!(json_of(&answer), json!({ "error": "Please log in." }));
        }
        // An admin sees numbers, never chats.
        let answer = admin.get(path).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(json_of(&answer)["next"], "/admin");
        assert!(!answer.body.contains("Fake"));
    }
    let changed = "SELECT (SELECT COUNT(*) FROM alerts WHERE done_at IS NOT NULL)
         + (SELECT COUNT(*) FROM sales)";
    for (path, body) in posts() {
        let full = format!("/api/dashboard{path}");
        let nobody = send(&site, &full, "", &owner.csrf, body.clone()).await;
        assert_eq!(nobody.status, StatusCode::UNAUTHORIZED, "{path}");
        // No token, a wrong one, and the token of somebody else.
        for token in ["", "wrong", &admin.csrf] {
            let answer = send(&site, &full, &owner.cookie, token, body.clone()).await;
            assert_eq!(answer.status, StatusCode::FORBIDDEN, "{path}");
        }
        let answer = admin.post(path, body).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(store.count(changed).await, 0, "{path}");
    }
    // Nothing opens before a starting password is changed.
    store
        .run_sql("UPDATE users SET must_change = 1 WHERE email = 'staff@example.com'")
        .await;
    let staff = Person::log_in(&site, STAFF).await;
    for path in GETS {
        let answer = staff.get(path).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(json_of(&answer)["next"], "/password");
    }
}

#[tokio::test]
async fn lists_come_page_by_page_and_filters_work() {
    let site = site_with_leads().await;
    let store = &site.store;
    store
        .run_sql(
            "WITH RECURSIVE n(i) AS (SELECT 5 UNION ALL SELECT i + 1 FROM n WHERE i < 60)
             INSERT INTO leads (id, builder_id, name, contact_name, area, created_at)
             SELECT i, 1, 'Test Buyer ' || i, 'Fake Many ' || i, 'Many', '2026-12-21T10:00:00'
             FROM n",
        )
        .await;
    let owner = Person::log_in(&site, OWNER).await;
    let first = owner.page("/leads").await["leads"].take();
    let all = first["total"].as_u64().unwrap();
    assert_eq!(first["rows"].as_array().unwrap().len(), 25);
    assert_eq!((&first["page"], &first["pages"]), (&json!(1), &json!(3)));
    // The newest first, and every lead exactly once.
    assert_eq!(names(&first["rows"])[0], "Fake Four");
    let mut ids = std::collections::BTreeSet::new();
    for page in 1..=3 {
        let page = owner.page(&format!("/leads?page={page}")).await;
        for row in page["leads"]["rows"].as_array().unwrap() {
            assert!(ids.insert(row["id"].as_u64().unwrap()));
        }
    }
    assert_eq!(ids.len() as u64, all);
    // Too high, too low or not a number is no error.
    for (page, shown) in [("99", 3), ("0", 1), ("-1", 1), ("x", 1), ("", 1)] {
        let page = owner.page(&format!("/leads?page={page}")).await;
        assert_eq!(page["leads"]["page"], shown);
    }

    for (query, total) in [
        ("q=many", 56),
        ("area=Many&q=many+7", 1),
        ("q=98000+00002", 1),
        ("status=booked", 2),
        ("bhk=2", 1),
        ("project=2", 2),
        ("project=1", 1),
        ("q=nobody", 0),
    ] {
        let page = owner.page(&format!("/leads?{query}")).await;
        assert_eq!(page["leads"]["total"], total, "{query}");
        assert_eq!(page["all"], all, "{query}");
    }
    let page = owner.page("/visits?project=1").await;
    assert_eq!(page["counts"]["upcoming"], 1);
    let page = owner.page("/alerts?project=1").await;
    assert_eq!(page["counts"]["open"], 1); // not the one about project 2
}

#[tokio::test]
async fn an_alert_can_be_marked_as_done() {
    let site = site_with_leads().await;
    let owner = Person::log_in(&site, OWNER).await;
    let done = owner.post("/alerts/3/done", json!({})).await;
    assert_eq!(done.status, StatusCode::OK);
    let answer = json_of(&owner.get("/alerts").await);
    assert_eq!(answer["frame"]["open_alerts"], 2);
    let page = owner.page("/alerts?show=done").await;
    assert_eq!(page["alerts"]["rows"][0]["summary"], "Of lead four");
    assert_eq!(page["alerts"]["rows"][0]["done"], "Today, 14:30");
    let missing = owner.post("/alerts/99/done", json!({})).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_sale_asks_about_the_units_left_and_can_be_undone() {
    let site = site_with_leads().await;
    let store = &site.store;
    store
        .run_sql("UPDATE units SET units_left = 1 WHERE id = 1")
        .await;
    let owner = Person::log_in(&site, OWNER).await;
    let sales = "SELECT COUNT(*) FROM sales WHERE undone_at IS NULL";
    let left = "SELECT units_left FROM units WHERE id = 1";

    let wrong = json!({ "unit": "1", "sold_on": "2026-12-23", "price_lakh": "x" });
    let answer = owner.post("/leads/2/sale", wrong).await;
    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    let message = json_of(&answer)["error"].to_string();
    assert!(message.contains("in the future") && message.contains("Sale price"));

    let mut sale = json!({ "unit": "1", "sold_on": "2026-12-22", "price_lakh": "88.45" });
    let asked = json_of(&owner.post("/leads/2/sale", sale.clone()).await);
    assert_eq!(
        (&asked["question"]["before"], &asked["question"]["after"]),
        (&json!(1), &json!(0))
    );
    assert_eq!(store.count(sales).await, 0);

    sale["reduce"] = json!("yes");
    let saved = json_of(&owner.post("/leads/2/sale", sale.clone()).await);
    assert_eq!(saved, json!({ "saved": true }));
    assert_eq!((store.count(sales).await, store.count(left).await), (1, 0));
    let again = owner.post("/leads/2/sale", sale).await;
    assert_eq!(again.status, StatusCode::UNPROCESSABLE_ENTITY);

    let page = owner.page("/leads/2").await;
    let text = page["sale"]["current"]["text"].as_str().unwrap();
    assert!(text.contains("88.45 lakh"), "{text}");
    // An old page can't undo another sale.
    let old = json_of(&owner.post("/leads/2/sale/undo", json!({ "sale": 9 })).await);
    assert_eq!(old["undone"], false);
    let undone = json_of(&owner.post("/leads/2/sale/undo", json!({ "sale": 1 })).await);
    assert_eq!(undone["undone"], true);
    assert_eq!((store.count(sales).await, store.count(left).await), (0, 1));
    let page = owner.page("/leads/2").await;
    assert_eq!(page["sale"]["undone"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn react_shows_the_five_pages_with_the_same_login_rules() {
    let site = site_with_react().await;
    fill(&site.store).await;
    let react = |answer: &Answer| answer.body == "<div id=\"root\"></div>";
    let pages = [
        "/dashboard",
        "/dashboard/leads?status=new",
        "/dashboard/leads/2",
        "/dashboard/visits",
        "/dashboard/alerts",
    ];
    let staff = Person::log_in(&site, STAFF).await;
    let admin = Person::log_in(&site, ADMIN).await;
    for path in pages {
        let page = site.get(path, &staff.cookie).await;
        assert!(page.status == StatusCode::OK && react(&page), "{path}");
        // Without a login the same files come, and they show the login page.
        let page = site.get(path, "").await;
        assert!(page.status == StatusCode::UNAUTHORIZED && react(&page));
        let page = site.get(path, &admin.cookie).await;
        assert_eq!(page.headers["location"], "/admin", "{path}");
    }
    // The other pages open as before, with the same login.
    for path in ["/dashboard/projects", "/dashboard/campaigns"] {
        let page = site.get(path, &staff.cookie).await;
        assert!(page.status == StatusCode::OK && page.body.contains("Demo Homes"));
    }
    let settings = site.get("/dashboard/settings", &staff.cookie).await;
    assert_eq!(settings.status, StatusCode::FORBIDDEN);
    site.store
        .run_sql("UPDATE users SET must_change = 1 WHERE email = 'staff@example.com'")
        .await;
    let page = site.get("/dashboard", &staff.cookie).await;
    assert_eq!(page.headers["location"], "/password");
}
