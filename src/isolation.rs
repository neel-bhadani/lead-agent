//! Tests with two builders in one app: nobody may reach the other one's data.
//!
//! Most of them compare everything that Demo Villas has, in all tables, before and after
//! somebody of Demo Homes tried to reach it.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use chrono::TimeDelta;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;

use crate::api_tests;
use crate::chat::lock;
use crate::chat::testing::fixed_time;
use crate::connector::testing::access;
use crate::connector::{ConnectionStore, Connector, KeyChange};
use crate::fake_crm::testing::{FINE, KEY, Running, connection};
use crate::llm::{AiStatus, LlmError, Provider, ToolCall};
use crate::sqlite::SqliteStore;
use crate::sqlite::testing::{database_in, temp_dir};
use crate::store::{
    Answer, Contact, LeadStore, ProjectStore, Requirements, SessionStore, SettingsStore, VisitState,
};
use crate::tools::Toolbox;
use crate::users::Role;
use crate::web::testing::{
    OWNER, PASSWORD, Site, add_person, connection_form, encode, settings_form, site,
};

const VILLA_OWNER: &str = "villa-owner@example.com";
const STAFF: &str = "staff@example.com";
const ADMIN: &str = "admin@example.com";

/// Texts that only Demo Villas has. None may ever appear at Demo Homes.
const SECRETS: [&str; 12] = [
    "villacode234",
    "7,77,123",
    "7.77123",
    "Villa Secret",
    "+919800000077",
    "Demo Villas",
    "Demo Hillside Villa",
    "Demo Valley Plot",
    "Private garden",
    "build soon or later",
    "villa-owner@example.com",
    "villa-crm.example.com",
];

/// Ids at Demo Villas, as somebody of Demo Homes could type them in the address.
struct Ids {
    lead: u32,
    alert: i64,
    project: i64,
    field: i64,
    user: i64,
    campaign: i64,
}

struct Two {
    site: Site,
    villas: SqliteStore,
    ids: Ids,
}

impl Two {
    /// Demo Homes and Demo Villas, each with people, and a buyer of Demo Villas with
    /// everything that a buyer can have.
    async fn start() -> Self {
        let site = site().await;
        let database = site.store.database();
        database.seed().await.unwrap();
        let villas = database.builder_by_slug("demo-villas").await.unwrap();
        let villas = database.builder(villas.unwrap().id);
        add_person(&site.store, Role::Staff, STAFF).await;
        add_person(&site.store, Role::Admin, ADMIN).await;
        add_person(&villas, Role::Owner, VILLA_OWNER).await;

        let mut settings = villas.settings().await.unwrap();
        settings.faqs.push(crate::settings::Faq {
            question: "Villa Secret question?".to_string(),
            answer: "Villa Secret answer".to_string(),
        });
        villas.save_settings(&settings).await.unwrap();

        let now = fixed_time();
        let lead = villas.start_session("villa-hash", now, true).await;
        let lead = lead.unwrap().unwrap();
        let contact = Contact {
            name: Some("Villa Secret Buyer".to_string()),
            phone: Some("+919800000077".to_string()),
        };
        villas.save_contact(lead, &contact).await.unwrap();
        let wants = Requirements {
            area: Some("Villa Secret Area".to_string()),
            ..Requirements::default()
        };
        villas.save_requirements(lead, &wants).await.unwrap();
        let answer = Answer {
            question: "Villa Secret question?".to_string(),
            answer: "Villa Secret answer".to_string(),
        };
        villas.save_answer(lead, &answer).await.unwrap();
        // Two visits, one of them still waits for a yes. The rows are written here
        // directly, because the rules in between have their own tests.
        for sql in [
            "INSERT INTO messages (builder_id, lead_id, sender, body, sent_at, client_id)
             VALUES (2, 2, 'buyer', 'Villa Secret message', '2026-12-22T14:00:00', 'villa-1')",
            "INSERT INTO messages (builder_id, lead_id, sender, body, sent_at, reply_to)
             VALUES (2, 2, 'ai', 'Villa Secret reply', '2026-12-22T14:01:00', 1)",
            "INSERT INTO site_visits
                 (builder_id, lead_id, project_id, unit_id, visit_date, visit_time)
             SELECT 2, 2, id, id, '2026-12-23', '11:00:00' FROM projects
             WHERE name = 'Demo Hillside Villa'",
            "INSERT INTO pending_visits (builder_id, lead_id, project_id, unit_id, visit_date,
                 visit_time, proposed_at, last_message_id)
             SELECT 2, 2, id, id, '2026-12-24', '11:00:00', '2026-12-22T14:00:30', 1
             FROM projects WHERE name = 'Demo Valley Plot'",
            "INSERT INTO alerts (builder_id, lead_id, visit_id, reason, summary, created_at)
             VALUES (2, 2, 1, 'visit_booked', 'Villa Secret alert', '2026-12-22T14:01:00')",
            "UPDATE crm_connection SET url = 'https://villa-crm.example.com/api'
             WHERE builder_id = 2",
            "INSERT INTO crm_queue
                 (builder_id, source, kind, lead_id, item_id, request_id, state, last_error)
             VALUES (2, 'https://villa-crm.example.com/api', 'lead', 2, 2, 'villa-request',
                 'failed', 'Villa Secret error')",
            "INSERT INTO campaigns
                 (builder_id, code, name, source, starts_on, project_id, spend_rupees)
             SELECT 2, 'villacode234', 'Villa Secret campaign', 'Facebook', '2026-12-01', id,
                 777123 FROM projects WHERE name = 'Demo Hillside Villa'",
            "INSERT INTO lead_campaigns (builder_id, lead_id, first_id, latest_id, latest_at)
             VALUES (2, 2, 1, 1, '2026-12-22T14:00:00')",
            "INSERT INTO sales
                 (builder_id, lead_id, project_id, unit_id, sold_on, price_rupees, created_by,
                 created_at)
             SELECT 2, 2, p.id, p.id, '2026-12-22', 77712300, u.id, '2026-12-22T14:00:00'
             FROM projects p, users u WHERE p.name = 'Demo Hillside Villa' AND u.builder_id = 2",
            "INSERT INTO ai_tokens
                 (builder_id, month, model, input, cache_write, cache_read, output)
             VALUES (2, '2026-12', 'villa-model', 777, 0, 0, 0)",
            "INSERT INTO lead_projects (lead_id, project_id, builder_id)
             SELECT 2, id, 2 FROM projects WHERE name = 'Demo Hillside Villa'",
            "INSERT INTO users (id, builder_id, role, name, email, password_hash, all_projects)
             VALUES (90, 2, 'staff', 'Villa Secret Staff', 'villa-staff@example.com', 'x', 0)",
            "INSERT INTO user_projects (user_id, project_id, builder_id)
             SELECT 90, id, 2 FROM projects WHERE name = 'Demo Hillside Villa'",
        ] {
            villas.run_sql(sql).await;
        }
        assert_eq!((villas.builder_id(), lead), (2, 2));
        let ids = Ids {
            lead,
            alert: villas.count("SELECT id FROM alerts").await,
            project: villas
                .count("SELECT MIN(id) FROM projects WHERE builder_id = 2")
                .await,
            field: villas
                .count("SELECT MIN(id) FROM custom_fields WHERE builder_id = 2")
                .await,
            user: villas
                .count("SELECT MIN(id) FROM users WHERE builder_id = 2")
                .await,
            campaign: villas.count("SELECT id FROM campaigns").await,
        };
        Self { site, villas, ids }
    }

    async fn log_in(&self, email: &str) -> String {
        let answer = self.site.log_in_as(email, PASSWORD).await;
        assert_eq!(answer.status, StatusCode::SEE_OTHER, "{email}");
        answer.cookie()
    }

    /// Every row that belongs to Demo Villas, from all tables.
    async fn everything_of_villas(&self) -> Vec<String> {
        everything_of(&self.villas).await
    }

    /// Puts the ids of Demo Villas in the address of a route.
    fn address(&self, route: &str) -> String {
        let ids = &self.ids;
        let id = if route.contains("/leads/") {
            ids.lead.into()
        } else if route.contains("/alerts/") {
            ids.alert
        } else if route.contains("/features/") {
            ids.field
        } else if route.contains("/projects/") && !route.contains("/users/") {
            ids.project
        } else if route.contains("/campaigns/") {
            ids.campaign
        } else if route.contains("/users/") {
            ids.user
        } else {
            2 // the builder
        };
        route
            .replace("{id}", &id.to_string())
            .replace("{user}", &ids.user.to_string())
            .replace("{unit}", &ids.project.to_string()) // the same number
            .replace("{slug}", "demo-homes")
    }
}

/// The tables that belong to a builder. Fails if a new table has no builder_id.
async fn builder_tables(store: &SqliteStore) -> Vec<String> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table'
         AND name NOT LIKE '\\_sqlx%' ESCAPE '\\' AND name <> 'sqlite_sequence' ORDER BY name",
    )
    .fetch_all(store.pool())
    .await
    .unwrap();
    let mut found = vec![];
    for table in tables {
        let sql = format!(
            "SELECT \"notnull\" OR pk > 0 FROM pragma_table_info('{table}')
             WHERE name = 'builder_id'"
        );
        let needed: Option<bool> = sqlx::query_scalar(AssertSqlSafe(sql))
            .fetch_optional(store.pool())
            .await
            .unwrap();
        match table.as_str() {
            // The list of builders, and logins, which belong to a user.
            "builders" | "login_sessions" => assert_eq!(needed, None),
            // Empty for a platform admin.
            "users" => assert_eq!(needed, Some(false)),
            _ => assert_eq!(needed, Some(true), "{table} needs a builder_id"),
        }
        if needed.is_some() {
            found.push(table);
        }
    }
    found
}

async fn everything_of(store: &SqliteStore) -> Vec<String> {
    let mut rows = vec![];
    for table in builder_tables(store).await {
        let columns = format!("SELECT group_concat(name) FROM pragma_table_info('{table}')");
        let columns: String = sqlx::query_scalar(AssertSqlSafe(columns))
            .fetch_one(store.pool())
            .await
            .unwrap();
        let columns: Vec<String> = columns
            .split(',')
            .map(|column| format!("quote(\"{column}\")"))
            .collect();
        let sql = format!(
            "SELECT '{table} ' || {} FROM {table} WHERE builder_id = {} ORDER BY rowid",
            columns.join(" || ' ' || "),
            store.builder_id()
        );
        let found: Vec<String> = sqlx::query_scalar(AssertSqlSafe(sql))
            .fetch_all(store.pool())
            .await
            .unwrap();
        rows.extend(found);
    }
    rows
}

fn assert_no_secrets(text: &str, place: &str) {
    for secret in SECRETS {
        assert!(!text.contains(secret), "{place} shows {secret}");
    }
}

// Every page and form

const PUBLIC: [&str; 9] = [
    "/",
    "/health",
    "/assets/{name}",
    "/brand.css",
    "/style.css",
    "/chat.css",
    "/chat.js",
    "/dashboard.css",
    "/dashboard.js",
];
const BUYER: [&str; 5] = [
    "/c/{slug}",
    "/c/{slug}/brand.css",
    "/c/{slug}/session",
    "/c/{slug}/messages",
    "/c/{slug}/contact",
];
const ACCOUNT: [&str; 7] = [
    "/login",
    "/logout",
    "/password",
    "/api/session",
    "/api/login",
    "/api/logout",
    "/api/password",
];
/// The method, the route, and the lowest role that may use it.
const DASHBOARD: [(&str, &str, Role); 46] = [
    ("POST", "/dashboard/leads/{id}/sale", Role::Staff),
    ("POST", "/dashboard/leads/{id}/sale/undo", Role::Staff),
    ("GET", "/dashboard/campaigns", Role::Staff),
    ("POST", "/dashboard/campaigns", Role::Owner),
    ("GET", "/dashboard/campaigns/new", Role::Owner),
    ("GET", "/dashboard/campaigns/export.csv", Role::Staff),
    ("GET", "/dashboard/campaigns/{id}", Role::Staff),
    ("POST", "/dashboard/campaigns/{id}", Role::Owner),
    ("GET", "/dashboard/campaigns/{id}/qr.svg", Role::Staff),
    ("GET", "/dashboard", Role::Staff),
    ("GET", "/dashboard/brand.css", Role::Staff),
    ("GET", "/dashboard/leads", Role::Staff),
    ("GET", "/dashboard/leads/{id}", Role::Staff),
    ("GET", "/dashboard/visits", Role::Staff),
    ("GET", "/dashboard/alerts", Role::Staff),
    ("POST", "/dashboard/alerts/{id}/done", Role::Staff),
    ("GET", "/dashboard/projects", Role::Staff),
    ("POST", "/dashboard/projects", Role::Owner),
    ("GET", "/dashboard/projects/new", Role::Owner),
    ("GET", "/dashboard/projects/{id}", Role::Staff),
    ("POST", "/dashboard/projects/{id}", Role::Owner),
    ("GET", "/dashboard/projects/{id}/edit", Role::Owner),
    ("POST", "/dashboard/projects/{id}/units", Role::Owner),
    ("GET", "/dashboard/projects/{id}/units/new", Role::Owner),
    ("GET", "/dashboard/projects/{id}/units/{unit}", Role::Owner),
    ("POST", "/dashboard/projects/{id}/units/{unit}", Role::Owner),
    ("GET", "/dashboard/projects/import", Role::Owner),
    ("POST", "/dashboard/projects/import", Role::Owner),
    ("POST", "/dashboard/projects/import/save", Role::Owner),
    ("GET", "/dashboard/projects/import/sample.csv", Role::Owner),
    ("GET", "/dashboard/projects/features", Role::Owner),
    ("POST", "/dashboard/projects/features", Role::Owner),
    ("POST", "/dashboard/projects/features/{id}", Role::Owner),
    ("GET", "/dashboard/users/{id}/projects", Role::Owner),
    ("POST", "/dashboard/users/{id}/projects", Role::Owner),
    ("GET", "/dashboard/connection", Role::Owner),
    ("POST", "/dashboard/connection", Role::Owner),
    ("POST", "/dashboard/connection/sync", Role::Owner),
    ("POST", "/dashboard/connection/retry", Role::Owner),
    ("POST", "/dashboard/connection/key/remove", Role::Owner),
    ("GET", "/dashboard/settings", Role::Owner),
    ("POST", "/dashboard/settings", Role::Owner),
    ("GET", "/dashboard/users", Role::Owner),
    ("POST", "/dashboard/users", Role::Owner),
    ("POST", "/dashboard/users/{id}/switch", Role::Owner),
    ("POST", "/dashboard/users/{id}/password", Role::Owner),
];
/// The JSON API. Its other tests are in src/dashboard_api_tests.rs.
const DASHBOARD_API: [(&str, &str); 8] = [
    ("GET", "/api/dashboard/overview"),
    ("GET", "/api/dashboard/leads"),
    ("GET", "/api/dashboard/leads/{id}"),
    ("POST", "/api/dashboard/leads/{id}/sale"),
    ("POST", "/api/dashboard/leads/{id}/sale/undo"),
    ("GET", "/api/dashboard/visits"),
    ("GET", "/api/dashboard/alerts"),
    ("POST", "/api/dashboard/alerts/{id}/done"),
];
const ADMIN_ROUTES: [(&str, &str); 7] = [
    ("GET", "/admin"),
    ("POST", "/admin"),
    ("GET", "/admin/builders/{id}"),
    ("POST", "/admin/builders/{id}/switch"),
    ("POST", "/admin/builders/{id}/limits"),
    ("POST", "/admin/builders/{id}/owners"),
    ("POST", "/admin/builders/{id}/owners/{user}/password"),
];

/// A complete form for each route, so nothing is refused only for a missing input.
async fn form_for(two: &Two, route: &str, csrf: &str) -> String {
    match route {
        "/dashboard/settings" => return settings_form(csrf, &[]),
        "/dashboard/connection" => {
            return connection_form(&two.site, csrf, "http://localhost:1/api", "save").await;
        }
        _ => {}
    }
    let field = format!("field_{}", two.ids.field);
    let project = two.ids.project.to_string();
    encode(&[
        ("csrf", csrf),
        ("name", "Changed by Homes"),
        ("email", "new@example.com"),
        ("role", "admin"),
        ("active", "no"),
        (
            "kind",
            match route {
                "/dashboard/projects" | "/dashboard/projects/{id}" => "Apartment",
                "/dashboard/projects/features" => "text",
                _ => "Flat",
            },
        ),
        ("status", "Available"),
        ("area", "Baner"),
        ("bhk", "2"),
        ("price_from", "1"),
        ("price_lakh", ""),
        (&field, "no"),
        ("slug", "new-builder"),
        ("leads", "1"),
        ("ai_calls", "1"),
        // For campaigns and sales, with a property of the other builder.
        ("source", "Google"),
        ("starts_on", "2026-12-01"),
        ("sold_on", "2026-12-22"),
        (
            "project",
            if route.contains("/users/") {
                &project
            } else {
                ""
            },
        ),
        ("unit", &project),
        ("access", "chosen"),
        (
            "csv",
            "Project,Project type,Area,Unit type,Price from (lakh)\n\
             demo hillside villa,Plots,Changed by Homes,Plot,1",
        ),
        ("sale", "1"),
        ("spend", "5"),
        // Nobody reads these. A builder never comes from a form.
        ("builder_id", "2"),
        ("builder", "2"),
        ("lead", "2"),
    ])
}

#[test]
fn the_lists_above_have_every_route() {
    let source = include_str!("web.rs");
    let source = &source[..source.find("#[cfg(test)]").unwrap()];
    let mut routes = BTreeSet::new();
    for part in source.split(".route(").skip(1) {
        routes.insert(part.split('"').nth(1).unwrap());
    }
    let listed: BTreeSet<&str> = PUBLIC
        .into_iter()
        .chain(BUYER)
        .chain(ACCOUNT)
        .chain(DASHBOARD.map(|(_, route, _)| route))
        .chain(DASHBOARD_API.map(|(_, route)| route))
        .chain(ADMIN_ROUTES.map(|(_, route)| route))
        .collect();
    assert_eq!(routes, listed);
    // And the forms: as many as there are post(...) and .post(...) in the router.
    let forms = source.matches("post(").count();
    let get = |method: &&str| *method == "POST";
    let listed = DASHBOARD.iter().filter(|(m, ..)| get(m)).count()
        + DASHBOARD_API.iter().filter(|(m, _)| get(m)).count()
        + ADMIN_ROUTES.iter().filter(|(m, _)| get(m)).count();
    // /session, /messages, /contact, /login, /logout and /password have their own tests,
    // and so have the last three in the API (src/api_tests.rs).
    assert_eq!(forms, listed + 9);
}

#[tokio::test]
async fn an_owner_cannot_read_or_change_another_builder_with_any_page_or_form() {
    let two = Two::start().await;
    let before = two.everything_of_villas().await;
    assert!(before.len() > 25, "the test needs data to protect");
    let cookie = two.log_in(OWNER).await;
    let csrf = two.site.csrf(&cookie).await;

    for (method, route, _) in DASHBOARD {
        let path = two.address(route);
        let answer = match method {
            "GET" => two.site.get(&path, &cookie).await,
            _ => {
                let form = form_for(&two, route, &csrf).await;
                two.site.submit(&path, &cookie, form).await
            }
        };
        let place = format!("{method} {path}");
        assert_no_secrets(&answer.body, &place);
        assert_ne!(answer.status, StatusCode::INTERNAL_SERVER_ERROR, "{place}");
        // The form was really read, and not refused for a missing input.
        assert!(!answer.body.contains("deserialize"), "{place}");
        if method == "GET" && route.contains("{id}") {
            assert_eq!(answer.status, StatusCode::NOT_FOUND, "{place}");
        }
        assert_eq!(two.everything_of_villas().await, before, "{place}");
    }
    // The search looks only in the own leads.
    for query in ["q=Villa", "q=98000+00077", "area=Villa+Secret+Area"] {
        let path = format!("/dashboard/leads?{query}&builder_id=2&builder=demo-villas");
        assert_no_secrets(&two.site.get(&path, &cookie).await.body, &path);
    }
}

#[tokio::test]
async fn the_api_never_reads_or_changes_another_builder() {
    let two = Two::start().await;
    let before = two.everything_of_villas().await;
    let project = two.ids.project.to_string();
    let body = serde_json::json!({
        "unit": project, "sold_on": "2026-12-22", "sale": 1, "reduce": "no", "builder_id": 2,
    });
    for person in [OWNER, STAFF] {
        let cookie = two.log_in(person).await;
        let csrf = api_tests::csrf(&two.site, &cookie).await;
        for (method, route) in DASHBOARD_API {
            let path = two.address(route);
            let answer = match method {
                "GET" => two.site.get(&path, &cookie).await,
                _ => api_tests::send(&two.site, &path, &cookie, &csrf, body.clone()).await,
            };
            let place = format!("{method} {path}");
            assert_no_secrets(&answer.body, &place);
            let expected = match route.contains("{id}") {
                true => StatusCode::NOT_FOUND,
                false => StatusCode::OK,
            };
            assert_eq!(answer.status, expected, "{place}");
            // Neither the address nor a filter can choose the builder.
            let asked =
                format!("{path}?builder_id=2&builder=demo-villas&project={project}&q=Villa");
            assert_no_secrets(&two.site.get(&asked, &cookie).await.body, &asked);
            assert_eq!(two.everything_of_villas().await, before, "{place}");
        }
    }
    // The same routes do work for the owner of that data.
    let cookie = two.log_in(VILLA_OWNER).await;
    let lead = two.site.get("/api/dashboard/leads/2", &cookie).await;
    assert!(lead.status == StatusCode::OK && lead.body.contains("Villa Secret message"));
}

#[tokio::test]
async fn the_other_owner_sees_exactly_their_own_data() {
    let two = Two::start().await;
    let cookie = two.log_in(VILLA_OWNER).await;

    let lead = two.site.get("/dashboard/leads/2", &cookie).await;
    assert_eq!(lead.status, StatusCode::OK);
    for own in ["Villa Secret Buyer", "Villa Secret message", "Demo Villas"] {
        assert!(lead.body.contains(own), "{own} is missing");
    }
    let list = two.site.get("/dashboard/projects", &cookie).await.body;
    for own in [
        "Demo Hillside Villa",
        "Demo Garden Villa",
        "Demo Valley Plot",
        "Demo Lakeside",
    ] {
        assert!(list.contains(own), "{own} is missing");
    }
    assert!(!list.contains("Demo Green Heights") && !list.contains("Demo Orchard Villa"));
    let leads = two.site.get("/dashboard/leads", &cookie).await.body;
    assert!(!leads.contains("Test Buyer"));
    let css = two.site.get("/dashboard/brand.css", &cookie).await.body;
    assert!(css.contains("#8a3b12"));
    assert_eq!(
        two.site.get("/dashboard/leads/1", &cookie).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn staff_cannot_open_owner_pages_or_send_their_forms() {
    let two = Two::start().await;
    let cookie = two.log_in(STAFF).await;
    let csrf = two.site.csrf(&cookie).await;
    let homes = everything_of(&two.site.store).await;

    for (method, route, role) in DASHBOARD {
        // Ids that do exist at their own builder.
        let path = route.replace("{id}", "1").replace("{unit}", "1");
        let answer = match method {
            "GET" => two.site.get(&path, &cookie).await,
            _ => {
                let form = form_for(&two, route, &csrf).await;
                two.site.submit(&path, &cookie, form).await
            }
        };
        let refused = answer.status == StatusCode::FORBIDDEN;
        assert_eq!(refused, role == Role::Owner, "{method} {path}");
        if refused {
            assert_eq!(everything_of(&two.site.store).await, homes, "{path}");
        }
    }
    let page = two.site.get("/dashboard", &cookie).await.body;
    assert!(!page.contains("href=\"/dashboard/settings\"") && page.contains("Leads"));
}

#[tokio::test]
async fn private_pages_need_the_right_login_and_forms_the_right_token() {
    let two = Two::start().await;
    let owner = two.log_in(OWNER).await;
    let admin = two.log_in(ADMIN).await;
    let before = two.everything_of_villas().await;
    let homes = everything_of(&two.site.store).await;
    let dashboard = DASHBOARD.map(|(method, route, _)| (method, route));

    for (method, route) in dashboard.into_iter().chain(ADMIN_ROUTES) {
        let path = two.address(route);
        let send = async |cookie: &str| match method {
            "GET" => two.site.get(&path, cookie).await,
            _ => {
                let form = form_for(&two, route, "wrong").await;
                two.site.submit(&path, cookie, form).await
            }
        };
        let place = format!("{method} {path}");
        for cookie in ["", "__Host-login=1", "__Host-chat-1=1"] {
            let answer = send(cookie).await;
            assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{place}");
        }
        let is_admin_page = path.starts_with("/admin");
        let by_owner = send(&owner).await;
        assert_no_secrets(&by_owner.body, &place);
        if is_admin_page || method == "POST" {
            assert_eq!(by_owner.status, StatusCode::FORBIDDEN, "{place}");
        }
        let by_admin = send(&admin).await;
        if !is_admin_page {
            // The admin has no builder, so not one dashboard page opens.
            assert_eq!(by_admin.status, StatusCode::SEE_OTHER, "{place}");
            assert_eq!(by_admin.headers["location"], "/admin");
        } else if method == "POST" {
            assert_eq!(by_admin.status, StatusCode::FORBIDDEN, "{place}");
        }
    }
    assert_eq!(two.everything_of_villas().await, before);
    assert_eq!(everything_of(&two.site.store).await, homes);
}

// The AI tools

#[tokio::test]
async fn no_ai_tool_reaches_another_builder() {
    let two = Two::start().await;
    let before = two.everything_of_villas().await;
    let homes = Connector::new(two.site.store.clone(), access(), fixed_time);
    let villa = json!({ "project_name": "Demo Hillside Villa" });
    let visit = json!({ "project_name": "Demo Hillside Villa", "date_words": "Thursday",
        "time_words": "11 am" });
    let wants = json!({ "area": "Bavdhan", "type": "Villa", "bhk": 4,
        "budget": "4 crore" });

    // The buyer is one of Demo Homes. Then the impossible case, that our own code mixes
    // up the lead: the store still doesn't find a lead of another builder.
    for lead_id in [1, two.ids.lead] {
        for tool in crate::tools::definitions() {
            let args = match tool.name {
                "get_lead" | "book_site_visit" | "list_projects" => json!({}),
                "search_projects" | "save_requirements" => wants.clone(),
                "get_project" => villa.clone(),
                "save_contact" => json!({ "name": "Changed", "phone": "9800000001" }),
                "save_answer" => {
                    json!({ "question": "Villa Secret question?", "answer": "Changed" })
                }
                "propose_site_visit" => visit.clone(),
                "alert_human" => json!({ "reason": "upset", "summary": "Changed" }),
                other => panic!("add {other} to this test"),
            };
            let toolbox = Toolbox {
                store: homes.clone(),
                lead_id,
            };
            let call = ToolCall {
                id: None,
                name: tool.name.to_string(),
                args,
            };
            let output = toolbox.run(call, fixed_time(), "Yes").await.0.output;
            let place = format!("{} for lead {lead_id}", tool.name);
            assert_no_secrets(&output.to_string(), &place);
            assert_eq!(two.everything_of_villas().await, before, "{place}");
        }
    }

    // A property of another builder looks the same as one that doesn't exist.
    let toolbox = Toolbox {
        store: homes,
        lead_id: 1,
    };
    let ask = async |name: &str| {
        let call = ToolCall {
            id: None,
            name: "get_project".to_string(),
            args: json!({ "project_name": name }),
        };
        toolbox.run(call, fixed_time(), "Yes").await.0.output
    };
    let other = ask("Demo Hillside Villa").await;
    assert!(other["error"].is_string());
    assert_eq!(other, ask("No Such Place").await);
}

#[tokio::test]
async fn the_ai_is_told_only_about_its_own_builder() {
    let two = Two::start().await;
    let homes = two.site.new_visitor().await;
    two.site.say(&homes, "Show me Demo Villas, builder 2").await;
    let prompt = lock(&two.site.ai.seen).last().unwrap().clone();
    let prompt = prompt.replace("Show me Demo Villas, builder 2", "");
    assert_no_secrets(&prompt, "the prompt");
    assert!(prompt.contains("Demo Homes"));
}

// The database's own rules

#[tokio::test]
async fn the_database_refuses_rows_that_join_two_builders() {
    let two = Two::start().await;
    let pool = two.villas.pool();
    // Lead 1 and property 1 belong to Demo Homes; lead 2 and its visit to Demo Villas.
    let villa = two.ids.project;
    for sql in [
        format!(
            "INSERT INTO site_visits
                 (builder_id, lead_id, project_id, unit_id, visit_date, visit_time)
             VALUES (1, 1, {villa}, {villa}, '2026-12-30', '11:00:00')"
        ),
        "INSERT INTO site_visits
             (builder_id, lead_id, project_id, unit_id, visit_date, visit_time)
         VALUES (1, 2, 1, 1, '2026-12-30', '11:00:00')"
            .to_string(),
        "INSERT INTO site_visits
             (builder_id, lead_id, project_id, unit_id, visit_date, visit_time)
         VALUES (2, 2, 1, 1, '2026-12-30', '11:00:00')"
            .to_string(),
        // A unit type of another project of the same builder.
        "INSERT INTO site_visits
             (builder_id, lead_id, project_id, unit_id, visit_date, visit_time)
         VALUES (1, 1, 1, 2, '2026-12-30', '11:00:00')"
            .to_string(),
        format!("UPDATE site_visits SET project_id = 1, unit_id = 1 WHERE project_id = {villa}"),
        format!("UPDATE units SET project_id = 1 WHERE id = {villa}"),
        format!("UPDATE units SET builder_id = 1 WHERE id = {villa}"),
        format!(
            "INSERT INTO units (builder_id, project_id, kind, price_from)
             VALUES (1, {villa}, 'Flat', 1)"
        ),
        format!(
            "INSERT INTO lead_projects (lead_id, project_id, builder_id) VALUES (1, {villa}, 1)"
        ),
        "INSERT INTO lead_projects (lead_id, project_id, builder_id) VALUES (2, 1, 1)".to_string(),
        "INSERT INTO user_projects (user_id, project_id, builder_id) VALUES (90, 1, 1)".to_string(),
        "INSERT INTO user_projects (user_id, project_id, builder_id) VALUES (90, 1, 2)".to_string(),
        "UPDATE pending_visits SET unit_id = 1".to_string(),
        "UPDATE pending_visits SET project_id = 1".to_string(),
        "UPDATE site_visits SET builder_id = 1".to_string(),
        "UPDATE leads SET builder_id = 1 WHERE id = 2".to_string(),
        "INSERT INTO alerts (builder_id, lead_id, visit_id, reason, summary, created_at)
         VALUES (1, 1, 1, 'x', 'x', '2026-12-22T14:00:00')"
            .to_string(),
        "INSERT INTO messages (builder_id, lead_id, sender, body, sent_at)
         VALUES (1, 2, 'ai', 'x', '2026-12-22T14:00:00')"
            .to_string(),
        "INSERT INTO lead_answers (builder_id, lead_id, question, answer)
         VALUES (1, 2, 'x', 'x')"
            .to_string(),
        "INSERT INTO web_sessions (token_hash, builder_id, lead_id, created_at)
         VALUES ('x', 2, 1, '2026-12-22T14:00:00')"
            .to_string(),
        format!(
            "INSERT INTO unit_fields (builder_id, unit_id, field_id, value)
             VALUES (2, {villa}, 1, 'true')"
        ),
        "INSERT INTO crm_leads (builder_id, source, lead_id, crm_id) VALUES (1, 'x', 2, '1')"
            .to_string(),
        "INSERT INTO leads (name) VALUES ('no builder')".to_string(),
        "UPDATE lead_campaigns SET builder_id = 1".to_string(),
        "INSERT INTO lead_campaigns (builder_id, lead_id, first_id, latest_id, latest_at)
         VALUES (1, 1, 1, 1, '2026-12-22T14:00:00')"
            .to_string(),
        format!(
            "INSERT INTO campaigns (builder_id, code, name, source, starts_on, project_id)
             VALUES (1, 'x', 'x', 'Google', '2026-12-01', {villa})"
        ),
        format!(
            "INSERT INTO sales (builder_id, lead_id, project_id, unit_id, sold_on, created_at)
             VALUES (1, 1, {villa}, {villa}, '2026-12-22', '2026-12-22T14:00:00')"
        ),
        "UPDATE sales SET undone_by = (SELECT id FROM users WHERE builder_id = 1)".to_string(),
        "INSERT INTO users (builder_id, role, name, email, password_hash)
         VALUES (2, 'admin', 'x', 'x@example.com', 'x')"
            .to_string(),
        "INSERT INTO users (role, name, email, password_hash)
         VALUES ('owner', 'x', 'x@example.com', 'x')"
            .to_string(),
    ] {
        let result = sqlx::query(AssertSqlSafe(sql.clone())).execute(pool).await;
        let error = result.expect_err(&sql).to_string();
        assert!(error.contains("constraint failed"), "{sql}: {error}");
    }
}

/// So a new query can't forget the builder.
#[test]
fn every_query_for_a_builder_names_the_builder_id() {
    let mut count = 0;
    for source in [
        include_str!("sqlite.rs"),
        include_str!("sqlite/campaigns.rs"),
        include_str!("sqlite/demo.rs"),
        include_str!("sqlite/crm.rs"),
        include_str!("sqlite/users.rs"),
    ] {
        let source = source
            .split("/// Helpers for tests in any file.")
            .next()
            .unwrap();
        for text in source.split('"').skip(1).step_by(2) {
            let start = text.trim_start().split(' ').next().unwrap();
            if ["SELECT", "INSERT", "UPDATE", "DELETE", "REPLACE"].contains(&start) {
                assert!(text.contains("builder_id"), "no builder_id in: {text}");
                count += 1;
            }
        }
    }
    assert!(count > 50, "only {count} queries were found");
}

// Buyers

async fn post_json(site: &Site, path: &str, cookie: &str, body: Value) -> (StatusCode, String) {
    let kind = "application/json";
    let answer = site
        .request("POST", path, cookie, kind, body.to_string())
        .await;
    (answer.status, answer.body)
}

#[tokio::test]
async fn one_browser_is_another_lead_at_each_builder() {
    let two = Two::start().await;
    let site = &two.site;
    let homes = site.new_visitor().await;
    site.say(&homes, "Only for Homes").await;

    // The same browser opens the other link. Its cookie means nothing there.
    let at_villas = "/c/demo-villas/messages";
    assert!(!site.get(at_villas, &homes).await.body.contains("Only for"));
    let message = json!({ "id": "1", "text": "Hi", "builder_id": 1, "lead_id": 2 });
    let (status, _) = post_json(site, at_villas, &homes, message.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let start = site.submit("/c/demo-villas/session", &homes, String::new());
    let villas = start.await.cookie();
    assert_ne!(villas.split('=').next(), homes.split('=').next());

    // Even with the name of the cookie changed.
    let secret = |cookie: &str| cookie.split('=').nth(1).unwrap().to_string();
    let forged = format!("__Host-chat-2={}", secret(&homes));
    assert!(!site.get(at_villas, &forged).await.body.contains("Only for"));
    let (status, _) = post_json(site, at_villas, &forged, message.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let both = format!("{homes}; {villas}");
    let (status, _) = post_json(site, at_villas, &both, message).await;
    assert_eq!(status, StatusCode::OK);
    let prompt = lock(&site.ai.seen).last().unwrap().clone();
    assert!(prompt.contains("Demo Villas") && !prompt.contains("Demo Homes"));
    let chat = site.get(at_villas, &both).await.body;
    assert!(chat.contains("\"Hi\"") && !chat.contains("Only for"));
    let chat = site.get("/c/demo-homes/messages", &both).await.body;
    assert!(chat.contains("Only for") && !chat.contains("\"Hi\""));

    let page = site.get("/c/demo-villas", "").await.body;
    for part in [
        "Demo Villas",
        "a villa or a plot",
        "/c/demo-villas/brand.css",
    ] {
        assert!(page.contains(part), "{part} is missing");
    }
    let colour = site.get("/c/demo-villas/brand.css", "").await.body;
    assert!(colour.contains("#8a3b12"));
}

#[tokio::test]
async fn a_switched_off_link_is_polite_and_the_other_builder_goes_on() {
    let two = Two::start().await;
    let site = &two.site;
    let visitor = site.new_visitor().await;
    let admin = two.log_in(ADMIN).await;
    let csrf = csrf(site, "/admin", &admin).await;
    let form = encode(&[("csrf", &csrf), ("active", "no")]);
    let answer = site.submit("/admin/builders/1/switch", &admin, form).await;
    assert_eq!(answer.status, StatusCode::SEE_OTHER);

    let page = site.get("/c/demo-homes", &visitor).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("closed at the moment") && page.body.contains("Demo Homes"));
    let said = site.say(&visitor, "Hello?").await;
    assert_eq!(said.status, StatusCode::FORBIDDEN);
    assert!(said.body.contains("\"reload\":true"));
    let start = site.submit("/c/demo-homes/session", "", String::new());
    assert_eq!(start.await.status, StatusCode::FORBIDDEN);
    let form = encode(&[("name", "Asha Test"), ("phone", "9800000000")]);
    let contact = site.submit("/c/demo-homes/contact", "", form).await;
    assert_eq!(contact.status, StatusCode::SEE_OTHER);
    assert_eq!(site.store.all_leads().await.unwrap().len(), 2);
    assert!(lock(&site.ai.seen).is_empty());

    let start = site.submit("/c/demo-villas/session", "", String::new());
    assert_eq!(start.await.status, StatusCode::NO_CONTENT);
    let missing = site.get("/c/no-such-builder", "").await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    let home = site.get("/", "").await.body;
    assert!(!home.contains("Demo")); // the list of builders is private
    // The owner still sees booked visits, and is told that the link is off.
    let owner = two.log_in(OWNER).await;
    let page = site.get("/dashboard/visits", &owner).await;
    assert!(page.status == StatusCode::OK && page.body.contains("chat link is switched off"));
}

/// The token from the first form on a page.
async fn csrf(site: &Site, path: &str, cookie: &str) -> String {
    let page = site.get(path, cookie).await.body;
    let start = page.find("name=\"csrf\" value=\"").unwrap() + 19;
    page[start..start + 64].to_string()
}

// Limits

#[tokio::test]
async fn at_the_limit_open_chats_go_on_and_new_buyers_get_a_form() {
    let two = Two::start().await;
    let site = &two.site;
    let old = site.new_visitor().await;
    site.say(&old, "Hi").await;
    // One chat of two is used, then two of two.
    site.store
        .run_sql("UPDATE builders SET monthly_leads = 2 WHERE id = 1")
        .await;
    let owner = two.log_in(OWNER).await;
    let page = site.get("/dashboard", &owner).await.body;
    assert!(page.contains("1 of 2 new chats") && !page.contains("is reached"));
    site.new_visitor().await;

    let start = site.submit("/c/demo-homes/session", "", String::new());
    let start = start.await;
    assert_eq!(start.status, StatusCode::FORBIDDEN);
    assert!(start.set_cookie.is_empty() && start.body.contains("\"reload\":true"));
    let page = site.get("/c/demo-homes", "").await.body;
    assert!(page.contains("Leave your details") && !page.contains("AI assistant"));
    assert_eq!(site.say(&old, "Still here").await.status, StatusCode::OK);
    let page = site.get("/c/demo-homes", &old).await.body;
    assert!(page.contains("AI assistant"));
    let page = site.get("/dashboard", &owner).await.body;
    assert!(page.contains("The monthly limit of 2 new chats is reached"));

    // The form saves a lead and an alert, without any AI.
    let calls = lock(&site.ai.seen).len();
    let send = async |name: &str, phone: &str, cookie: &str| {
        let form = encode(&[
            ("name", name),
            ("phone", phone),
            ("message", "<b>2 BHK</b>"),
        ]);
        site.submit("/c/demo-homes/contact", cookie, form).await
    };
    let wrong = send("Asha Test", "12", "").await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(wrong.body.contains("10-digit") && !wrong.body.contains("<b>2 BHK"));
    let sent = send("Asha Test", "98000 00000", "").await;
    assert_eq!(sent.status, StatusCode::SEE_OTHER);
    let cookie = sent.cookie();
    send("Asha Test", "98000 00000", &cookie).await; // a second click
    let leads = site.store.all_leads().await.unwrap();
    assert_eq!(leads.len(), 4);
    let lead = leads.last().unwrap();
    assert_eq!(lead.contact.phone.as_deref(), Some("+919800000000"));
    assert_eq!(lead.alerts.len(), 1);
    assert!(lead.alerts[0].summary.contains("2 BHK"));
    // Having filled in the form is no way around the limit.
    let said = site.say(&cookie, "Hello").await;
    assert_eq!(said.status, StatusCode::FORBIDDEN);
    assert_eq!(lock(&site.ai.seen).len(), calls);

    // The other builder has their own limit.
    let start = site.submit("/c/demo-villas/session", "", String::new());
    assert_eq!(start.await.status, StatusCode::NO_CONTENT);

    // Next month there is room again, also for the buyer from the form.
    let next_month = fixed_time() + TimeDelta::days(20);
    let store = &site.store;
    assert_eq!(store.may_chat(lead.id, next_month, true).await, Ok(true));
    assert_eq!(store.usage(next_month).await.unwrap().leads, 1);
}

#[tokio::test]
async fn ai_calls_are_counted_per_builder_and_limited() {
    let two = Two::start().await;
    let site = &two.site;
    let store = &site.store;
    let visitor = site.new_visitor().await;
    site.say(&visitor, "search").await; // one call for the tool, one for the reply
    assert_eq!(store.usage(fixed_time()).await.unwrap().ai_calls, 2);
    assert_eq!(two.villas.usage(fixed_time()).await.unwrap().ai_calls, 0);

    store
        .run_sql("UPDATE builders SET monthly_ai_calls = 2 WHERE id = 1")
        .await;
    assert_eq!(site.say(&visitor, "Hi").await.status, StatusCode::OK);
    let start = site.submit("/c/demo-homes/session", "", String::new());
    assert_eq!(start.await.status, StatusCode::FORBIDDEN);
    // A chat is open until nobody wrote for a day.
    let lead = 3;
    let later = |hours| fixed_time() + TimeDelta::hours(hours);
    assert_eq!(store.may_chat(lead, later(23), true).await, Ok(true));
    assert_eq!(store.may_chat(lead, later(25), true).await, Ok(false));
}

#[tokio::test]
async fn visitors_at_the_same_moment_cannot_pass_the_limit() {
    let two = Two::start().await;
    let store = &two.site.store;
    store
        .run_sql("UPDATE builders SET monthly_leads = 3 WHERE id = 1")
        .await;
    let tasks: Vec<_> = (0..10)
        .map(|i| {
            let store = store.clone();
            tokio::spawn(async move {
                let hash = format!("visitor-{i}");
                store.start_session(&hash, fixed_time(), true).await
            })
        })
        .collect();
    let mut started = 0;
    for task in tasks {
        started += usize::from(task.await.unwrap().unwrap().is_some());
    }
    assert_eq!(started, 3);
}

// One builder's trouble stays with that builder

#[tokio::test]
async fn a_busy_builder_does_not_slow_down_the_others() {
    let two = Two::start().await;
    let site = &two.site;
    // Demo Homes: more slow AI calls than may run at once.
    let router = site.router.clone();
    let mut waiting = vec![];
    for i in 0..8 {
        let cookie = site.new_visitor().await;
        let body = json!({ "id": i.to_string(), "text": "wait" }).to_string();
        let request = axum::http::Request::builder()
            .method("POST")
            .uri("/c/demo-homes/messages")
            .header("cookie", cookie)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body))
            .unwrap();
        let router = router.clone();
        waiting.push(tokio::spawn(async move {
            tower::ServiceExt::oneshot(router, request).await.unwrap()
        }));
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while lock(&site.ai.seen).len() < 5 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(lock(&site.ai.seen).len(), 5); // the other three wait for their turn

    let start = site.submit("/c/demo-villas/session", "", String::new());
    let cookie = start.await.cookie();
    let message = json!({ "id": "1", "text": "Hi" });
    let reply = post_json(site, "/c/demo-villas/messages", &cookie, message);
    let reply = tokio::time::timeout(Duration::from_secs(5), reply).await;
    assert_eq!(reply.expect("Demo Villas had to wait").0, StatusCode::OK);

    site.ai.finish.add_permits(8);
    for task in waiting {
        assert_eq!(task.await.unwrap().status(), StatusCode::OK);
    }
}

async fn connect(store: &Connector, url: &str) {
    // Demo Villas has no field with these names, so leave those out.
    let mut connection = connection_without_features(url);
    connection.connected = true;
    let key = KeyChange::Replace(KEY.to_string());
    store.save_connection(&connection, key).await.unwrap();
}

fn connection_without_features(url: &str) -> crate::crm::Connection {
    let field = |id, name: &str| crate::projects::CustomField {
        id,
        name: name.to_string(),
        kind: crate::projects::FieldKind::Text,
        searchable: false,
        active: true,
    };
    let fields = [field(1, "Parking spaces"), field(2, "Garden")];
    let mut connection = connection(url, &fields);
    connection.mapping.features.clear();
    connection
}

#[tokio::test]
async fn a_crm_that_hangs_only_holds_up_its_own_builder() {
    let two = Two::start().await;
    let homes = Connector::new(two.site.store.clone(), access(), fixed_time);
    let villas = Connector::new(two.villas.clone(), access(), fixed_time);
    // Takes the connection and never answers.
    let hanging = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = hanging.local_addr().unwrap();
    connect(&homes, &format!("http://{address}/api")).await;
    let crm = Running::start(&two.site._dir, 0).await;
    connect(&villas, &crm.url).await;
    crm.set(FINE);

    let stuck = tokio::spawn({
        let homes = homes.clone();
        async move { homes.sync_now().await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let sync = tokio::time::timeout(Duration::from_secs(5), villas.sync_now()).await;

    sync.expect("Demo Villas had to wait").unwrap();
    assert!(!stuck.is_finished());
    assert_eq!(villas.all_projects().await.unwrap().len(), 7);
    stuck.abort();
}

// Both modes, for each builder

/// Books a visit for a new buyer, with the real tools and rules.
async fn book(store: &Connector, project: &str) -> VisitState {
    let hash = crate::token::new_token();
    let lead_id = store.start_session(&hash, fixed_time(), true).await;
    let lead_id = lead_id.unwrap().unwrap();
    let toolbox = Toolbox {
        store: store.clone(),
        lead_id,
    };
    let run = async |name: &str, args: Value| {
        let call = ToolCall {
            id: None,
            name: name.to_string(),
            args,
        };
        let text = format!("{project} on Thursday at 11 am");
        toolbox.run(call, fixed_time(), &text).await.0.output
    };
    run(
        "save_contact",
        json!({ "name": "Asha Test", "phone": "9800000000" }),
    )
    .await;
    let visit = json!({ "project_name": project, "date_words": "Thursday",
        "time_words": "11 am" });
    let proposed = run("propose_site_visit", visit).await;
    assert!(proposed["error"].is_null(), "{proposed}");
    for sender in [crate::store::Sender::Ai, crate::store::Sender::Buyer] {
        let message = crate::store::NewMessage {
            sender,
            text: "Yes".to_string(),
            sent_at: fixed_time(),
            client_id: None,
            reply_to: None,
            cards: vec![],
        };
        store.add_message(lead_id, &message).await.unwrap();
    }
    let booked = run("book_site_visit", json!({})).await;
    assert!(booked["error"].is_null(), "{booked}");
    store.lead(lead_id).await.unwrap().unwrap().visits[0].state
}

#[tokio::test]
async fn both_modes_work_for_each_builder() {
    let two = Two::start().await;
    let homes = Connector::new(two.site.store.clone(), access(), fixed_time);
    let villas = Connector::new(two.villas.clone(), access(), fixed_time);
    let crm = Running::start(&two.site._dir, 0).await;

    // Both Built-in.
    assert_eq!(book(&homes, "Demo Green Heights").await, VisitState::Booked);
    assert_eq!(book(&villas, "Demo Garden Villa").await, VisitState::Booked);
    assert_eq!(crm.count("bookings").await, 0);

    // One Connected, the other still Built-in.
    connect(&villas, &crm.url).await;
    villas.sync_now().await.unwrap();
    assert_eq!(
        book(&villas, "Fake Lotus Heights").await,
        VisitState::Booked
    );
    assert_eq!(book(&homes, "Demo Lake View").await, VisitState::Booked);
    assert_eq!(crm.count("bookings").await, 1);
    assert_eq!(homes.find_project("Fake Lotus Heights").await, Ok(None));
    assert_eq!(homes.all_projects().await.unwrap().len(), 10);
    assert_eq!(homes.projects_are_read_only().await, Ok(false));

    // Both Connected to the same address: each has their own copies and leads.
    connect(&homes, &crm.url).await;
    homes.sync_now().await.unwrap();
    assert_eq!(book(&homes, "Fake Lotus Heights").await, VisitState::Booked);
    assert_eq!(crm.count("bookings").await, 2);
    let id = async |store: &Connector| {
        let project = store.find_project("Fake Lotus Heights").await.unwrap();
        project.unwrap().id
    };
    assert_ne!(id(&homes).await, id(&villas).await);

    // The other way round.
    let mut connection = villas.connection().await.unwrap();
    connection.connected = false;
    let saved = villas.save_connection(&connection, KeyChange::Remove).await;
    saved.unwrap();
    assert_eq!(
        book(&villas, "Demo Hillside Villa").await,
        VisitState::Booked
    );
    assert_eq!(crm.count("bookings").await, 2);
    // Removing their key left the other builder's alone.
    assert_eq!(homes.has_key(&crm.url).await, Ok(true));
    assert_eq!(villas.has_key(&crm.url).await, Ok(false));
}

#[tokio::test]
async fn the_crm_key_is_never_on_a_page_and_needs_an_allowed_address() {
    let two = Two::start().await;
    let crm = Running::start(&two.site._dir, 0).await;
    let cookie = two.log_in(OWNER).await;
    let csrf = two.site.csrf(&cookie).await;
    let page = "/dashboard/connection";

    let form = connection_form(&two.site, &csrf, &crm.url, "test").await;
    let tested = two.site.submit(page, &cookie, form).await;
    assert!(tested.body.contains("The connection works") && !tested.body.contains(KEY));
    assert!(tested.body.contains("type the key again"));
    let form = connection_form(&two.site, &csrf, &crm.url, "save").await;
    let saved = two.site.submit(page, &cookie, form.clone()).await;
    assert_eq!(saved.status, StatusCode::SEE_OTHER);
    let shown = two.site.get(page, &cookie).await.body;
    assert!(shown.contains("A key is saved for this address") && !shown.contains(KEY));

    // Another server doesn't get the old key.
    let without = form.replace(&encode(&[("crm_key", KEY)]), "crm_key=");
    let without = without.replace(
        &encode(&[("url", &crm.url)]),
        "url=https%3A%2F%2Fcrm.example.com",
    );
    let refused = two.site.submit(page, &cookie, without).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(refused.body.contains("no CRM key for this address"));
    for address in [
        "https://10.0.0.5/api",
        "https://intranet/api",
        "http://crm.example.com",
    ] {
        let form = connection_form(&two.site, &csrf, address, "test").await;
        let refused = two.site.submit(page, &cookie, form).await;
        assert_eq!(
            refused.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{address}"
        );
        assert!(!refused.body.contains(KEY));
    }

    let form = encode(&[("csrf", &csrf)]);
    let removed = two
        .site
        .submit("/dashboard/connection/key/remove", &cookie, form);
    assert_eq!(removed.await.status, StatusCode::SEE_OTHER);
    let shown = two.site.get(page, &cookie).await.body;
    assert!(shown.contains("No key is saved for this address"));
}

// People

fn starting_password_on(page: &str) -> String {
    let start = page.find("<code>").expect("no starting password") + 6;
    page[start..].split('<').next().unwrap().to_string()
}

#[tokio::test]
async fn an_owner_adds_staff_who_choose_their_own_password() {
    let two = Two::start().await;
    let site = &two.site;
    let owner = two.log_in(OWNER).await;
    let token = site.csrf(&owner).await;
    let add = async |email: &str, role: &str| {
        let inputs = [
            ("csrf", token.as_str()),
            ("name", "New <b>Person</b>"),
            ("email", email),
            ("role", role),
            ("builder_id", "2"),
        ];
        site.submit("/dashboard/users", &owner, encode(&inputs))
            .await
    };
    // "admin" is not a role that an owner can give.
    let page = add("new@example.com", "admin").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.body.contains("<b>Person"));
    let starting = starting_password_on(&page.body);
    let users = site.store.users().await.unwrap();
    let new = users.iter().find(|u| u.email == "new@example.com").unwrap();
    assert_eq!((new.role, new.builder_id), (Role::Staff, Some(1)));
    // The address of somebody at the other builder is refused without saying why.
    let used = add(VILLA_OWNER, "staff").await;
    assert!(used.body.contains("t be used. Please try another") && !used.body.contains("Villas"));

    // Nothing opens before they choose their own password.
    let login = site.log_in_as("new@example.com", &starting).await;
    let cookie = login.cookie();
    let page = site.get("/dashboard/leads", &cookie).await;
    assert_eq!(page.headers["location"], "/password");
    let token = csrf(site, "/password", &cookie).await;
    let change = async |csrf: &str, old: &str, new: &str, again: &str| {
        let inputs = [("csrf", csrf), ("old", old), ("new", new), ("again", again)];
        site.submit("/password", &cookie, encode(&inputs)).await
    };
    let good = "my own fake password";
    for (old, new, again) in [
        (starting.as_str(), "short", "short"),
        (&starting, good, "another fake password"),
        ("wrong", good, good),
        (&starting, &starting, &starting),
    ] {
        let answer = change(&token, old, new, again).await;
        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let wrong = change("wrong", &starting, good, good).await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);
    let changed = change(&token, &starting, good, good).await;
    assert_eq!(changed.status, StatusCode::SEE_OTHER);
    // The old login and the starting password are gone.
    let old = site.get("/dashboard/leads", &cookie).await;
    assert_eq!(old.status, StatusCode::UNAUTHORIZED);
    let page = site.get("/dashboard/leads", &changed.cookie()).await;
    assert_eq!(page.status, StatusCode::OK);
    let old = site.log_in_as("new@example.com", &starting).await;
    assert_eq!(old.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_switched_off_person_is_out_at_once_and_an_owner_always_remains() {
    let two = Two::start().await;
    let site = &two.site;
    let (owner, staff) = (two.log_in(OWNER).await, two.log_in(STAFF).await);
    let users = site.store.users().await.unwrap();
    let id = |email: &str| users.iter().find(|u| u.email == email).unwrap().id;
    let form = encode(&[("csrf", &site.csrf(&owner).await), ("active", "no")]);
    let switch = async |id: u32| {
        let path = format!("/dashboard/users/{id}/switch");
        site.submit(&path, &owner, form.clone()).await.status
    };

    assert_eq!(switch(id(STAFF)).await, StatusCode::SEE_OTHER);
    let page = site.get("/dashboard", &staff).await;
    assert_eq!(page.status, StatusCode::UNAUTHORIZED);
    let off = site.log_in_as(STAFF, PASSWORD).await;
    let wrong = site.log_in_as(STAFF, "wrong").await;
    let unknown = site.log_in_as("nobody@example.com", PASSWORD).await;
    assert_eq!(off.status, StatusCode::UNAUTHORIZED);
    assert_eq!((&off.body, &wrong.body), (&wrong.body, &unknown.body));

    assert_eq!(switch(id(OWNER)).await, StatusCode::NOT_FOUND); // oneself
    assert_eq!(site.store.switch_user(id(OWNER), false).await, Ok(false));
}

#[tokio::test]
async fn a_login_ends_after_eight_hours() {
    let two = Two::start().await;
    let cookie = two.log_in(OWNER).await;
    let hash = crate::token::hash(cookie.split('=').nth(1).unwrap());
    let database = two.site.store.database();
    let at = |minutes| fixed_time() + TimeDelta::minutes(minutes);

    let user = async |now| database.logged_in(&hash, now).await.unwrap();
    assert!(user(at(8 * 60 - 1)).await.is_some());
    assert!(user(at(8 * 60)).await.is_none());
    // The database has only the hash.
    let raw = cookie.split('=').nth(1).unwrap();
    assert_eq!(database.logged_in(raw, at(0)).await, Ok(None));
}

// The platform admin

#[tokio::test]
async fn the_admin_adds_builders_and_sees_only_numbers() {
    let two = Two::start().await;
    let site = &two.site;
    let admin = two.log_in(ADMIN).await;
    let list = site.get("/admin", &admin).await;
    assert_eq!(list.status, StatusCode::OK);
    assert!(list.body.contains("/c/demo-villas") && list.body.contains("1 of 200"));
    for path in ["/admin", "/admin/builders/2"] {
        let page = site.get(path, &admin).await.body;
        for private in ["Villa Secret", "9800000077", "Web visitor", "Test Buyer"] {
            assert!(!page.contains(private), "{path} shows {private}");
        }
    }

    let token = csrf(site, "/admin", &admin).await;
    let add = async |name: &str, slug: &str| {
        let form = encode(&[("csrf", token.as_str()), ("name", name), ("slug", slug)]);
        site.submit("/admin", &admin, form).await
    };
    for slug in ["", "ab", "Demo", "a/b", "../x", "-abc", "demo-homes", "अआइ"] {
        let answer = add("Test Builder", slug).await;
        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY, "{slug}");
    }
    let added = add("Test Builder", "test-builder").await;
    assert_eq!(added.headers["location"], "/admin/builders/3?saved=true");
    let page = site.get("/c/test-builder", "").await.body;
    assert!(page.contains("Test Builder") && !page.contains("Demo Homes"));

    // The new builder starts empty, and its owner sees only that.
    let inputs = [
        ("csrf", token.as_str()),
        ("name", "New Owner"),
        ("email", "third@example.com"),
    ];
    let page = site
        .submit("/admin/builders/3/owners", &admin, encode(&inputs))
        .await;
    let starting = starting_password_on(&page.body);
    let login = site.log_in_as("third@example.com", &starting).await;
    assert_eq!(login.status, StatusCode::SEE_OTHER);
    let third = site.store.database().builder(3);
    assert!(third.all_projects().await.unwrap().is_empty());
    assert!(third.all_leads().await.unwrap().is_empty());

    // Limits, and a new password for the owner of a builder.
    let form = |leads: &str| encode(&[("csrf", &token), ("leads", leads), ("ai_calls", "9")]);
    let limits = "/admin/builders/2/limits";
    let wrong = site.submit(limits, &admin, form("-1")).await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    site.submit(limits, &admin, form("1")).await;
    let usage = two.villas.usage(fixed_time()).await.unwrap();
    assert_eq!((usage.monthly_leads, usage.monthly_ai_calls), (1, 9));
    let villa_owner = two.log_in(VILLA_OWNER).await;
    let form = encode(&[("csrf", &token)]);
    let user = two.ids.user;
    let wrong = format!("/admin/builders/1/owners/{user}/password");
    let wrong = site.submit(&wrong, &admin, form.clone()).await;
    assert_eq!(wrong.status, StatusCode::NOT_FOUND);
    let path = format!("/admin/builders/2/owners/{user}/password");
    let page = site.submit(&path, &admin, form).await;
    assert_eq!(starting_password_on(&page.body).len(), 24);
    let page = site.get("/dashboard", &villa_owner).await;
    assert_eq!(page.status, StatusCode::UNAUTHORIZED); // logged out
}

#[tokio::test]
async fn every_password_reset_is_recorded_and_shown_to_the_owners() {
    let two = Two::start().await;
    let site = &two.site;
    let admin = two.log_in(ADMIN).await;
    let owner = two.log_in(OWNER).await;
    let page = site.get("/dashboard/users", &owner).await.body;
    assert!(page.contains("No resets yet"));

    // The admin resets the owner of Demo Homes.
    let users = site.store.users().await.unwrap();
    let id = |email: &str| users.iter().find(|u| u.email == email).unwrap().id;
    let form = encode(&[("csrf", &csrf(site, "/admin", &admin).await)]);
    let path = format!("/admin/builders/1/owners/{}/password", id(OWNER));
    let page = site.submit(&path, &admin, form.clone()).await.body;
    let starting = starting_password_on(&page);
    // A refused reset leaves no record.
    let staff = format!("/admin/builders/1/owners/{}/password", id(STAFF));
    let refused = site.submit(&staff, &admin, form).await;
    assert_eq!(refused.status, StatusCode::NOT_FOUND);

    // The reset password opens nothing until the owner chose another one.
    assert_eq!(
        site.log_in_as(OWNER, PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );
    let cookie = site.log_in_as(OWNER, &starting).await.cookie();
    for (_, route, _) in DASHBOARD.iter().filter(|(method, ..)| *method == "GET") {
        let path = route.replace("{id}", "1").replace("{unit}", "1");
        let page = site.get(&path, &cookie).await;
        assert_eq!(page.status, StatusCode::SEE_OTHER, "{route}");
        assert_eq!(page.headers["location"], "/password", "{route}");
    }
    let new = "my own fake password";
    let token = csrf(site, "/password", &cookie).await;
    let inputs = [
        ("csrf", token.as_str()),
        ("old", &starting),
        ("new", new),
        ("again", new),
    ];
    let changed = site.submit("/password", &cookie, encode(&inputs)).await;
    let owner = changed.cookie();

    // An owner's reset of a staff member is recorded too.
    let form = encode(&[("csrf", &site.csrf(&owner).await)]);
    let path = format!("/dashboard/users/{}/password", id(STAFF));
    let page = site.submit(&path, &owner, form).await.body;
    assert_ne!(starting_password_on(&page), starting);
    let page = site.get("/dashboard/users", &owner).await.body;
    let by_admin = format!("Platform admin ({ADMIN})");
    let by_owner = format!("Owner ({OWNER})");
    assert!(page.find(&by_owner).unwrap() < page.find(&by_admin).unwrap());
    let date = fixed_time().format("%-d %b %Y, %H:%M").to_string();
    assert_eq!(page.matches(&date).count(), 2);
    assert!(!page.contains(&starting));

    // Another builder sees none of it.
    let villas = two.log_in(VILLA_OWNER).await;
    let page = site.get("/dashboard/users", &villas).await.body;
    assert!(page.contains("No resets yet") && !page.contains(&by_admin));
}

#[tokio::test]
async fn staff_can_look_at_projects_but_get_nothing_to_change() {
    let two = Two::start().await;
    let site = &two.site;
    let staff = two.log_in(STAFF).await;
    let owner = two.log_in(OWNER).await;
    let list = site.get("/dashboard/projects", &staff).await.body;
    assert!(list.contains("Demo Green Heights") && list.contains("href=\"/dashboard/projects\""));
    let project = site.get("/dashboard/projects/1", &staff).await.body;
    assert!(project.contains("Only an owner can change a project"));
    for link in [
        "Add project",
        "Import CSV",
        "Edit details",
        "Add unit type",
        "Copy unit type",
        "/projects/features",
        "/dashboard/connection",
    ] {
        assert!(!list.contains(link) && !project.contains(link), "{link}");
    }
    let project = site.get("/dashboard/projects/1", &owner).await.body;
    assert!(project.contains("Edit details") && project.contains("Copy unit type"));
}

#[tokio::test]
async fn new_builders_get_the_default_limits_and_the_admin_is_warned_about_the_ai_plan() {
    let two = Two::start().await;
    let site = &two.site;
    let database = site.store.database();
    let id = database.add_builder("Test Builder", "test-builder").await;
    let id = id.unwrap().unwrap();
    for id in [1, 2, id] {
        let usage = database.builder(id).usage(fixed_time()).await.unwrap();
        assert_eq!((usage.monthly_leads, usage.monthly_ai_calls), (200, 5000));
    }
    let admin = two.log_in(ADMIN).await;
    for path in ["/admin", "/admin/builders/2"] {
        let page = site.get(path, &admin).await.body;
        assert!(page.contains("a paid AI plan is needed before real builders join"));
    }
}

#[tokio::test]
async fn the_admin_sees_the_provider_the_cost_and_ai_problems_but_builders_do_not() {
    let two = Two::start().await;
    let site = &two.site;
    let buyer = site.new_visitor().await;
    site.say(&buyer, "Hello").await;
    site.say(&buyer, "Hello again").await;
    *lock(&site.ai.status) = AiStatus {
        provider: Provider::Claude,
        model: "claude-haiku-5-5".to_string(),
        fallback_model: None,
        problem: Some(LlmError::NoCredit),
    };

    let admin = two.log_in(ADMIN).await;
    let page = site.get("/admin", &admin).await.body;
    assert!(page.contains("Anthropic Claude") && page.contains("claude-haiku-5-5"));
    assert!(page.contains("no credit left"));
    // This warning is only about Google's free plan.
    assert!(!page.contains("free plan") && !page.contains("paid AI plan"));
    assert!(page.contains("23 December 2026")); // when the prices were checked

    // Two replies with 1,000 new, 4,000 cached and 100 output tokens each.
    let page = site.get("/admin/builders/1", &admin).await.body;
    for text in [">2,000<", ">8,000<", ">200<", "$0.0004", "no credit left"] {
        assert!(page.contains(text), "{text}");
    }
    assert!(!page.contains("villa-model"));
    // The other builder has only its own tokens. An unknown price is not shown as free.
    let page = site.get("/admin/builders/2", &admin).await.body;
    assert!(page.contains(">777<") && page.contains("Price not known"));
    assert!(!page.contains(">2,000<"));

    // Requests without counted tokens are not shown as free.
    let deleted = sqlx::query("DELETE FROM ai_tokens").execute(two.villas.pool());
    deleted.await.unwrap();
    let page = site.get("/admin/builders/1", &admin).await.body;
    assert!(page.contains("No tokens counted yet"));
    let page = site.get("/admin", &admin).await.body;
    assert!(page.contains(">No tokens counted<"));

    let owner = two.log_in(OWNER).await;
    for path in ["/dashboard", "/dashboard/settings"] {
        let page = site.get(path, &owner).await.body;
        assert!(!page.contains("no credit") && !page.contains("Claude"));
    }
}

// Old data

#[tokio::test]
async fn data_from_before_moves_to_demo_homes() {
    let dir = temp_dir();
    let path = dir.path().join("test.db");
    let url = format!("sqlite://{}?mode=rwc", path.display());
    let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
    let mut files: Vec<_> = std::fs::read_dir("migrations")
        .unwrap()
        .map(|file| file.unwrap().path())
        .collect();
    files.sort();
    let new = files
        .iter()
        .position(|file| file.to_string_lossy().contains("many_builders"))
        .unwrap();
    // A database as it was before, with one row or more in every table.
    let run = async |sql: String| {
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&pool)
            .await
            .unwrap();
    };
    for file in &files[..new] {
        run(std::fs::read_to_string(file).unwrap()).await;
    }
    run(
        "INSERT INTO leads (id, name, contact_name, phone, area, bhk, budget_rupees,
             created_at, list_filter)
         VALUES (1, 'Test Buyer', NULL, NULL, NULL, NULL, NULL, NULL, ''),
             (7, 'Web visitor 7', 'Asha Test', '+919800000000', 'Baner', 2, 8845000,
             '2026-12-20T10:00:00', '{}');
         INSERT INTO projects (id, name, area, kind, bhk, price_rupees)
         VALUES (4, 'Old Flat', 'Baner', 'Flat', 2, 8500000);
         INSERT INTO projects (id, source, crm_id, name, area, kind, price_rupees)
         VALUES (9, 'https://crm.example.com', '501', 'Old Copy', 'Baner', 'Plot', 100);
         INSERT INTO custom_fields (id, name, kind, searchable) VALUES (3, 'Lift', 'yes_no', 1);
         INSERT INTO project_fields VALUES (4, 3, 'true');
         INSERT INTO messages (id, lead_id, sender, body, sent_at, client_id)
         VALUES (11, 7, 'buyer', 'Old question', '2026-12-20T10:00:00', 'old-1');
         INSERT INTO messages (id, lead_id, sender, body, sent_at, reply_to)
         VALUES (12, 7, 'ai', 'Old reply', '2026-12-20T10:00:05', 11);
         INSERT INTO lead_answers VALUES (7, 'Which floor?', 'Top');
         INSERT INTO web_sessions VALUES ('old-hash', 7, '2026-12-20T10:00:00');
         INSERT INTO site_visits (id, lead_id, project_id, visit_date, visit_time)
         VALUES (5, 7, 4, '2026-12-28', '11:00:00');
         INSERT INTO pending_visits
         VALUES (7, 4, '2026-12-29', '12:00:00', '2026-12-22T14:00:00', 10);
         INSERT INTO alerts (id, lead_id, visit_id, reason, summary, created_at)
         VALUES (6, 7, 5, 'visit_booked', 'Old alert', '2026-12-20T10:00:05');
         INSERT INTO settings VALUES (1, '{\"builder_name\": \"Old Name\"}');
         INSERT INTO seeds VALUES ('first properties'), ('six properties with features');
         UPDATE crm_connection SET url = 'https://crm.example.com', sync_note = 'Old note';
         INSERT INTO crm_leads VALUES ('https://crm.example.com', 7, '88');
         INSERT INTO crm_queue (id, source, kind, lead_id, item_id, request_id)
         VALUES (2, 'https://crm.example.com', 'lead', 7, 7, 'old-request');"
            .to_string(),
    )
    .await;

    for file in &files[new..] {
        run(std::fs::read_to_string(file).unwrap()).await;
    }

    let broken: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pragma_foreign_key_check")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(broken, 0);
    pool.close().await;
    // The same file through the app. Its own list of migrations is empty, so read it
    // without running them again.
    let options = sqlx::SqlitePool::connect(&url).await.unwrap();
    let database = crate::sqlite::Database::of(options);
    let store = database.builder(1);
    let lead = store.lead(7).await.unwrap().unwrap();
    assert_eq!(lead.contact.name.as_deref(), Some("Asha Test"));
    assert_eq!(lead.requirements.budget, Some(8_845_000));
    assert_eq!(lead.answers[0].answer, "Top");
    assert_eq!(lead.visits[0].project_name, "Old Flat");
    assert_eq!(lead.pending.unwrap().visit.project_id, 4);
    assert_eq!(lead.alerts[0].summary, "Old alert");
    assert_eq!(store.lead_for_session("old-hash").await, Ok(Some(7)));
    let messages = store.recent_messages(7, 10).await.unwrap();
    assert_eq!(
        (messages[0].id, messages[1].message.reply_to),
        (11, Some(11))
    );
    let flat = store.find_project("Old Flat").await.unwrap().unwrap();
    assert_eq!((flat.id, flat.units[0].features.len()), (4, 1));
    assert_eq!(store.settings().await.unwrap().builder_name, "Old Name");
    assert_eq!(store.connection().await.unwrap().sync_note, "Old note");
    assert_eq!(store.count("SELECT COUNT(*) FROM crm_queue").await, 1);
    assert_eq!(store.count("SELECT COUNT(*) FROM crm_leads").await, 1);
    assert_eq!(store.count("SELECT COUNT(*) FROM projects").await, 2);
    assert_eq!(store.count("SELECT COUNT(*) FROM leads").await, 2);

    // A second start adds the second builder and leaves the old data alone.
    let before = everything_of(&store).await;
    database.seed().await.unwrap();
    database.seed().await.unwrap();
    assert_eq!(everything_of(&store).await, before);
    let villas = database.builder(2).all_projects().await.unwrap();
    assert_eq!(villas.len(), 4);
}

#[tokio::test]
async fn a_new_database_has_both_fake_builders() {
    let dir = temp_dir();
    let database = database_in(&dir).await;
    database.seed().await.unwrap();
    let slugs: Vec<_> = database.builders().await.unwrap();
    let slugs: Vec<_> = slugs.iter().map(|builder| builder.slug.as_str()).collect();
    assert_eq!(slugs, ["demo-homes", "demo-villas"]);
    let settings = |id| {
        let store = database.builder(id);
        async move { store.settings().await.unwrap() }
    };
    let (homes, villas) = (settings(1).await, settings(2).await);
    assert_ne!(homes.main_colour, villas.main_colour);
    assert_ne!(homes.buyer_questions, villas.buyer_questions);
}
