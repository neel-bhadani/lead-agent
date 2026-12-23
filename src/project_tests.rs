//! Tests for projects with unit types: the pages, the CSV import, sales, what sales staff
//! may see, and the move of old data.

use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;

use crate::chat::testing::fixed_time;
use crate::connector::Connector;
use crate::connector::testing::access;
use crate::llm::ToolCall;
use crate::projects::{Availability, Kind, Project, ProjectType};
use crate::sqlite::SqliteStore;
use crate::sqlite::testing::temp_dir;
use crate::store::{LeadStore, SessionStore, SettingsStore};
use crate::tools::Toolbox;
use crate::users::Role;
use crate::web::testing::{Answer, OWNER, PASSWORD, Site, add_person, encode, site};

const STAFF: &str = "staff@example.com";

struct Person<'a> {
    site: &'a Site,
    cookie: String,
    csrf: String,
}

impl<'a> Person<'a> {
    async fn log_in(site: &'a Site, email: &str) -> Self {
        let cookie = site.log_in_as(email, PASSWORD).await.cookie();
        let csrf = site.csrf(&cookie).await;
        Self { site, cookie, csrf }
    }

    async fn see(&self, path: &str) -> Answer {
        let path = format!("/dashboard{path}");
        self.site.get(&path, &self.cookie).await
    }

    async fn send(&self, path: &str, inputs: &[(&str, &str)]) -> Answer {
        let path = format!("/dashboard{path}");
        let form = [&[("csrf", self.csrf.as_str())], inputs].concat();
        self.site.submit(&path, &self.cookie, encode(&form)).await
    }
}

/// Runs an AI tool for a lead.
async fn tool(store: &SqliteStore, lead_id: u32, name: &str, args: Value) -> Value {
    let toolbox = Toolbox {
        store: Connector::new(store.clone(), access(), fixed_time),
        lead_id,
    };
    let call = ToolCall {
        id: None,
        name: name.to_string(),
        args,
    };
    toolbox.run(call, fixed_time(), "Yes").await.0.output
}

async fn new_lead(store: &SqliteStore, hash: &str) -> u32 {
    let lead = store.start_session(hash, fixed_time(), true).await;
    lead.unwrap().unwrap()
}

async fn project(store: &SqliteStore, name: &str) -> Project {
    store.find_project(name).await.unwrap().unwrap()
}

// The pages

#[tokio::test]
async fn a_project_can_mix_unit_types_and_one_can_be_copied() {
    let site = site().await;
    let owner = Person::log_in(&site, OWNER).await;
    let details = [
        ("name", "Fake Town"),
        ("kind", "Mixed use"),
        ("stage", "Under construction"),
        ("area", "Kothrud"),
        ("city", "Pune"),
        ("rera", "FAKE-RERA-1"),
        ("amenities", "Gym, Lift, gym"),
        ("active", "yes"),
    ];
    let saved = owner.send("/projects", &details).await;
    assert_eq!(saved.status, StatusCode::SEE_OTHER);
    let id = project(&site.store, "Fake Town").await.id;
    let units = format!("/projects/{id}/units");
    let flat = [
        ("kind", "Flat"),
        ("bhk", "2"),
        ("price_from", "85"),
        ("price_to", "95.5"),
        ("units_left", "4"),
        ("status", "Available"),
    ];
    let saved = owner.send(&units, &flat).await;
    assert_eq!(saved.status, StatusCode::SEE_OTHER, "{}", saved.body);
    let shop = [
        ("kind", "Shop"),
        ("price_from", "60"),
        ("status", "Available"),
    ];
    owner.send(&units, &shop).await;

    // A copy is only a filled in form.
    let town = project(&site.store, "Fake Town").await;
    let unit = town.units.iter().find(|u| u.kind == Kind::Flat).unwrap();
    let copy = owner.see(&format!("{units}/new?copy={}", unit.id)).await;
    assert!(copy.body.contains("not saved yet") && copy.body.contains("value=\"95.5\""));
    let town = project(&site.store, "Fake Town").await;
    assert_eq!(town.units.len(), 2);
    let changed = flat.map(|(name, value)| match name {
        "bhk" => (name, "3"),
        _ => (name, value),
    });
    owner.send(&units, &changed).await;

    let page = owner.see(&format!("/projects/{id}")).await.body;
    for text in [
        "Mixed use",
        "Kothrud, Pune",
        "FAKE-RERA-1",
        "Gym, Lift",
        "2 BHK Flat",
        "3 BHK Flat",
        "from ₹85 lakh to ₹95.5 lakh",
        "Shop",
    ] {
        assert!(page.contains(text), "{text} is missing");
    }
    // No units left means Sold out, whatever the form says.
    let none = flat.map(|(name, value)| match name {
        "units_left" => (name, "0"),
        _ => (name, value),
    });
    let path = format!("{units}/{}", unit.id);
    owner.send(&path, &none).await;
    let town = project(&site.store, "Fake Town").await;
    let unit = town.units.iter().find(|u| u.id == unit.id).unwrap();
    assert_eq!(unit.status, Availability::SoldOut);
    // A unit type of another project is not found, and never moves.
    let path = format!("/projects/1/units/{}", unit.id);
    assert_eq!(owner.send(&path, &flat).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn projects_can_be_filtered_by_type_area_and_status() {
    let site = site().await;
    site.store
        .run_sql("UPDATE projects SET stage = 'Ready' WHERE name = 'Demo Lake View'")
        .await;
    site.store
        .run_sql("UPDATE projects SET active = 0 WHERE name = 'Demo Sky Towers'")
        .await;
    let owner = Person::log_in(&site, OWNER).await;
    for (query, shown, not) in [
        ("kind=Villas", "Demo Orchard Villa", "Demo Lake View"),
        ("area=wakad", "Demo Lake View", "Demo Green Heights"),
        ("status=Ready", "Demo Lake View", "Demo Green Heights"),
        ("status=Hidden", "Demo Sky Towers", "Demo Lake View"),
    ] {
        let page = owner.see(&format!("/projects?{query}")).await.body;
        assert!(page.contains(shown) && !page.contains(not), "{query}");
    }
    let page = owner.see("/projects?kind=Plots&area=Baner").await.body;
    assert!(page.contains("No projects match"));
}

// The CSV import

const FILE: &str = "Project,Project type,Area,Unit type,BHK,Price from (lakh),Units left\n\
    Fake Town,Mixed use,Kothrud,Flat,2,85,4\n\
    Fake Town,,,Shop,,60,\n\
    demo lake view,,,Shop,,55,1\n";

/// The value of a hidden input.
fn hidden<'a>(page: &'a str, name: &str) -> &'a str {
    let start = format!("name=\"{name}\" value=\"");
    let (_, rest) = page.split_once(&start).expect(name);
    rest.split('"').next().unwrap()
}

#[tokio::test]
async fn an_import_saves_nothing_until_the_owner_says_yes() {
    let site = site().await;
    let owner = Person::log_in(&site, OWNER).await;
    let before = site.store.all_projects().await.unwrap();

    let page = owner.send("/projects/import", &[("csv", FILE)]).await;
    assert_eq!(page.status, StatusCode::OK);
    for text in ["Nothing is saved yet", "3 unit types", "Already there"] {
        assert!(page.body.contains(text), "{text} is missing");
    }
    assert_eq!(site.store.all_projects().await.unwrap(), before);
    let plan = hidden(&page.body, "plan").to_string();

    // Another file than the one in the preview is shown first, and not saved.
    let changed = FILE.replace("85", "1");
    for (csv, plan) in [(changed.as_str(), plan.as_str()), (FILE, "")] {
        let inputs = [("csv", csv), ("plan", plan)];
        let answer = owner.send("/projects/import/save", &inputs).await;
        assert!(answer.body.contains("Nothing is saved yet"));
    }
    assert_eq!(site.store.all_projects().await.unwrap(), before);

    let inputs = [("csv", FILE), ("plan", plan.as_str())];
    let answer = owner.send("/projects/import/save", &inputs).await;
    assert_eq!(answer.status, StatusCode::SEE_OTHER);
    let town = project(&site.store, "Fake Town").await;
    assert_eq!((town.kind, town.units.len()), (ProjectType::MixedUse, 2));
    let old = project(&site.store, "Demo Lake View").await;
    assert_eq!((old.area.as_str(), old.units.len()), ("Wakad", 2));
    // The same file again is all duplicates.
    let again = owner.send("/projects/import/save", &inputs).await;
    assert_eq!(again.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(again.body.matches("already has a unit type").count(), 3);
}

#[tokio::test]
async fn import_mistakes_are_shown_and_nothing_is_saved() {
    let site = site().await;
    let owner = Person::log_in(&site, OWNER).await;
    let before = site.store.all_projects().await.unwrap();
    let bad = format!("{FILE}<script>alert(1)</script>,Castle,Baner,Flat,2,cheap,\n");
    let as_a_browser_sends_it = bad.replace('\n', "\r\n");
    for (path, bad) in [
        ("/projects/import", &bad),
        ("/projects/import", &as_a_browser_sends_it),
        ("/projects/import/save", &bad),
    ] {
        let page = owner.send(path, &[("csv", bad)]).await;
        assert_eq!(page.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(page.body.contains("Nothing was saved"));
        assert!(page.body.contains("Line 5: Price from must be"));
        assert!(!page.body.contains("<script>alert"));
        assert_eq!(site.store.all_projects().await.unwrap(), before);
    }
    let sample = owner.see("/projects/import/sample.csv").await;
    assert_eq!(sample.headers["content-type"], "text/csv; charset=utf-8");
    let fields = site.store.custom_fields().await.unwrap();
    assert!(crate::import::read(&sample.body, &before, &fields).is_ok());
}

// Sales

#[tokio::test]
async fn units_left_are_only_reduced_after_a_yes_and_undo_gives_them_back() {
    let site = site().await;
    let store = &site.store;
    store
        .run_sql("UPDATE units SET units_left = 1 WHERE id = 1")
        .await;
    let owner = Person::log_in(&site, OWNER).await;
    let sale = |reduce| [("unit", "1"), ("sold_on", "2026-12-22"), ("reduce", reduce)];
    let left = async || {
        let unit = project(store, "Demo Green Heights").await.units[0].clone();
        (unit.units_left, unit.status)
    };
    let sales = "SELECT COUNT(*) FROM sales WHERE undone_at IS NULL";
    let one = (Some(1), Availability::Available);

    let page = owner.send("/leads/1/sale", &sale("")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Reduce units left from 1 to 0?"));
    assert_eq!((store.count(sales).await, left().await), (0, one));

    owner.send("/leads/1/sale", &sale("no")).await;
    assert_eq!((store.count(sales).await, left().await), (1, one));
    owner.send("/leads/1/sale/undo", &[("sale", "1")]).await;
    assert_eq!((store.count(sales).await, left().await), (0, one));

    owner.send("/leads/1/sale", &sale("yes")).await;
    let none = (Some(0), Availability::SoldOut);
    assert_eq!((store.count(sales).await, left().await), (1, none));
    let page = owner.see("/projects/1").await.body;
    assert!(page.contains("Demo Green Heights (2 BHK Flat) on 22 Dec 2026"));
    owner.send("/leads/1/sale/undo", &[("sale", "2")]).await;
    assert_eq!((store.count(sales).await, left().await), (0, one));
}

// What sales staff may see

#[tokio::test]
async fn staff_with_chosen_projects_see_and_change_only_those() {
    let site = site().await;
    let store = &site.store;
    add_person(store, Role::Staff, STAFF).await;
    let users = store.users().await.unwrap();
    let staff_id = users.iter().find(|u| u.email == STAFF).unwrap().id;
    // Lead 2 has to do with projects 1 and 2, lead 3 only with 2, and lead 4 with none.
    for hash in ["a", "b", "c"] {
        new_lead(store, hash).await;
    }
    for sql in [
        "INSERT INTO site_visits
             (id, builder_id, lead_id, project_id, unit_id, visit_date, visit_time)
         VALUES (1, 1, 2, 1, 1, '2026-12-24', '11:00:00'),
             (2, 1, 2, 2, 2, '2026-12-25', '11:00:00'),
             (3, 1, 3, 2, 2, '2026-12-26', '11:00:00')",
        "INSERT INTO alerts (id, builder_id, lead_id, visit_id, reason, summary, created_at)
         VALUES (1, 1, 2, 1, 'visit_booked', 'About one', '2026-12-22T14:00:00'),
             (2, 1, 2, 2, 'visit_booked', 'About two', '2026-12-22T14:00:00'),
             (3, 1, 3, NULL, 'upset', 'Of lead three', '2026-12-22T14:00:00')",
        "INSERT INTO campaigns (id, builder_id, code, name, source, starts_on, project_id)
         VALUES (1, 1, 'one', 'Ad for one', 'Google', '2026-12-01', 1),
             (2, 1, 'two', 'Ad for two', 'Google', '2026-12-01', 2),
             (3, 1, 'all', 'Ad for all', 'Google', '2026-12-01', NULL)",
    ] {
        store.run_sql(sql).await;
    }
    let owner = Person::log_in(&site, OWNER).await;
    let staff = Person::log_in(&site, STAFF).await;
    let path = format!("/users/{staff_id}/projects");
    assert!(staff.see("/leads/3").await.status == StatusCode::OK); // all, until chosen
    // Neither of these may be guessed.
    let missing = owner.send(&path, &[("project", "1")]).await;
    assert_eq!(missing.status, StatusCode::UNPROCESSABLE_ENTITY);
    let refused = staff.send(&path, &[("access", "all")]).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let saved = owner.send(&path, &[("access", "chosen"), ("project", "1")]);
    assert_eq!(saved.await.status, StatusCode::SEE_OTHER);
    assert!(owner.see("/users").await.body.contains("1 chosen"));

    let gone = [
        "Demo Sky Towers",
        "About two",
        "Of lead three",
        "Ad for two",
        "Ad for all",
        "/dashboard/leads/3\"",
        "/dashboard/leads/4\"",
        "/dashboard/projects/2\"",
    ];
    for path in [
        "",
        "/leads",
        "/leads?project=2",
        "/leads/2",
        "/visits",
        "/visits?project=2",
        "/alerts",
        "/projects",
        "/projects/1",
        "/campaigns",
        "/campaigns?project=2",
        "/campaigns/1",
        "/campaigns/export.csv",
        "/campaigns/export.csv?project=2",
    ] {
        let page = staff.see(path).await;
        assert_eq!(page.status, StatusCode::OK, "{path}");
        for text in gone {
            assert!(!page.body.contains(text), "{path} shows {text}");
        }
    }
    assert!(staff.see("/leads/2").await.body.contains("About one"));
    for path in [
        "/leads/3",
        "/leads/4",
        "/projects/2",
        "/campaigns/2",
        "/campaigns/3",
        "/campaigns/2/qr.svg",
    ] {
        let page = staff.see(path).await;
        assert_eq!(page.status, StatusCode::NOT_FOUND, "{path}");
    }

    // Forms are checked in the same way.
    for alert in [2, 3] {
        staff.send(&format!("/alerts/{alert}/done"), &[]).await;
    }
    let done = "SELECT COUNT(*) FROM alerts WHERE done_at IS NOT NULL";
    assert_eq!(store.count(done).await, 0);
    staff.send("/alerts/1/done", &[]).await;
    assert_eq!(store.count(done).await, 1);
    let sale = |unit| [("unit", unit), ("sold_on", "2026-12-22")];
    let other_lead = staff.send("/leads/3/sale", &sale("1")).await;
    assert_eq!(other_lead.status, StatusCode::NOT_FOUND);
    let other_project = staff.send("/leads/2/sale", &sale("2")).await;
    assert_eq!(other_project.status, StatusCode::UNPROCESSABLE_ENTITY);

    // A sale in another project: they learn that, but not which, and can't undo it.
    owner.send("/leads/2/sale", &sale("2")).await;
    let sales = "SELECT COUNT(*) FROM sales WHERE undone_at IS NULL";
    assert_eq!(store.count(sales).await, 1);
    staff.send("/leads/2/sale/undo", &[("sale", "1")]).await;
    assert_eq!(store.count(sales).await, 1);
    let page = staff.see("/leads/2").await.body;
    assert!(page.contains("in a project that you can") && !page.contains("Sky Towers"));

    // The owner still sees everything, and one change gives it all back.
    assert!(owner.see("/alerts").await.body.contains("Of lead three"));
    owner.send(&path, &[("access", "all")]).await;
    assert_eq!(staff.see("/projects/2").await.status, StatusCode::OK);
}

#[tokio::test]
async fn pages_can_be_filtered_by_project() {
    let site = site().await;
    let store = &site.store;
    for hash in ["a", "b"] {
        new_lead(store, hash).await;
    }
    for sql in [
        "UPDATE leads SET created_at = '2026-12-20T10:00:00', phone = '+919800000000'",
        "INSERT INTO site_visits
             (builder_id, lead_id, project_id, unit_id, visit_date, visit_time)
         VALUES (1, 2, 1, 1, '2026-12-24', '11:00:00'), (1, 2, 2, 2, '2026-12-25', '11:00:00'),
             (1, 3, 2, 2, '2026-12-26', '11:00:00')",
        "INSERT INTO campaigns (id, builder_id, code, name, source, starts_on, project_id,
             spend_rupees)
         VALUES (1, 1, 'one', 'Ad for one', 'Google', '2026-12-01', 1, 5000),
             (2, 1, 'two', 'Ad for two', 'Google', '2026-12-01', 2, 7000)",
        "INSERT INTO lead_campaigns (builder_id, lead_id, first_id, latest_id, latest_at)
         VALUES (1, 2, 1, 1, '2026-12-20'), (1, 3, 2, 2, '2026-12-20')",
    ] {
        store.run_sql(sql).await;
    }
    let owner = Person::log_in(&site, OWNER).await;
    let leads = owner.see("/leads?project=1").await.body;
    assert!(leads.contains("/dashboard/leads/2\"") && !leads.contains("/dashboard/leads/3\""));
    let visits = owner.see("/visits?project=1").await.body;
    assert!(visits.contains("24 Dec") && !visits.contains("25 Dec"));
    let overview = owner.see("?project=1").await.body;
    assert!(overview.contains("<strong>1</strong> Upcoming visits"));

    // Only visits in project 2 count. The first ad was not for it, so it has no costs.
    let csv = owner.see("/campaigns/export.csv?project=2").await.body;
    let line = |name: &str| csv.lines().find(|line| line.contains(name)).unwrap();
    assert!(line("Ad for one").ends_with("\"0\",\"1\",\"1\",\"0\",\"\",\"\",\"\",\"\""));
    assert!(line("Ad for two").contains("\"0\",\"1\",\"1\",\"0\",\"7000\",\"7000\""));
    let csv = owner.see("/campaigns/export.csv?project=1").await.body;
    assert!(csv.contains("Ad for one") && !csv.contains("Ad for two"));
}

// The chat

#[tokio::test]
async fn a_buyer_from_an_ad_gets_the_area_of_its_project_if_they_gave_none() {
    let site = site().await;
    let store = &site.store;
    store
        .run_sql(
            "INSERT INTO campaigns (id, builder_id, code, name, source, starts_on, project_id)
             VALUES (1, 1, 'one', 'Ad', 'Google', '2026-12-01', 1)",
        )
        .await;
    let ask = |name: &str| json!({ "project_name": name });
    let mut areas = vec![];
    for (hash, own_area, asks_about) in [
        ("a", None, "Demo Green Heights"),
        ("b", Some("Wakad"), "Demo Green Heights"),
        ("c", None, "Demo Lake View"),
    ] {
        let lead = new_lead(store, hash).await;
        store.came_from(lead, 1, fixed_time()).await.unwrap();
        if let Some(area) = own_area {
            tool(store, lead, "save_requirements", json!({ "area": area })).await;
        }
        tool(store, lead, "get_project", ask(asks_about)).await;
        let lead = store.lead(lead).await.unwrap().unwrap();
        areas.push(lead.requirements.area);
    }
    let baner = Some("Baner".to_string());
    assert_eq!(areas, [baner, Some("Wakad".to_string()), None]);
}

// Demo data

#[tokio::test]
async fn demo_projects_come_and_go_and_one_that_is_used_stays_hidden() {
    let site = site().await;
    let store = &site.store;
    let own = store.all_projects().await.unwrap();
    assert!(store.add_demo_data(fixed_time()).await.unwrap());
    let names = [
        "Demo Garden Residency",
        "Demo Business Centre",
        "Demo Palm Houses",
    ];
    for name in names {
        assert!(project(store, name).await.demo);
    }
    let flats = project(store, "Demo Garden Residency").await;
    assert!(flats.units.iter().any(|u| u.kind == Kind::Shop));
    // A real buyer asks about one of them.
    let lead = new_lead(store, "a").await;
    let ask = json!({ "project_name": "Demo Palm Houses" });
    tool(store, lead, "get_project", ask).await;

    assert!(store.remove_demo_data().await.unwrap());
    let left = store.all_projects().await.unwrap();
    assert_eq!(left.len(), own.len() + 1);
    let kept = project(store, "Demo Palm Houses").await;
    assert!(!kept.active);
    let broken = "SELECT COUNT(*) FROM pragma_foreign_key_check";
    assert_eq!(store.count(broken).await, 0);

    assert!(store.add_demo_data(fixed_time()).await.unwrap());
    assert!(project(store, "Demo Palm Houses").await.active);
}

// Old data

#[tokio::test]
async fn every_old_property_becomes_a_project_with_one_unit_type() {
    let dir = temp_dir();
    let url = format!("sqlite://{}?mode=rwc", dir.path().join("test.db").display());
    let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
    let files = std::fs::read_dir("migrations").unwrap();
    let mut files: Vec<_> = files.map(|file| file.unwrap().path()).collect();
    files.sort();
    let new = files
        .iter()
        .position(|file| file.to_string_lossy().contains("projects_and_units"))
        .unwrap();
    let run = async |sql: String| {
        let done = sqlx::raw_sql(AssertSqlSafe(sql)).execute(&pool).await;
        done.unwrap();
    };
    let count = async |sql: &str| -> i64 {
        let query = sqlx::query_scalar(AssertSqlSafe(sql.to_string()));
        query.fetch_one(&pool).await.unwrap()
    };
    for file in &files[..new] {
        run(std::fs::read_to_string(file).unwrap()).await;
    }
    run(
        "INSERT INTO builders (id, slug, name) VALUES (2, 'two', 'Two');
         INSERT INTO users (id, builder_id, role, name, email, password_hash)
         VALUES (1, 1, 'staff', 'Fake Staff', 'staff@example.com', 'x');
         INSERT INTO projects (id, builder_id, name, area, kind, bhk, price_rupees, status,
             size_sqft, possession_date)
         VALUES (4, 1, 'Old Flat', 'Baner', 'Flat', 2, 8845000, 'Available', 1000, '2027-05-01'),
             (5, 1, 'Old Shop', 'Baner', 'Shop', NULL, 6000000, 'Sold', NULL, NULL),
             (6, 2, 'Old Plot', 'Mulshi', 'Plot', NULL, 100, 'Hidden', NULL, NULL);
         INSERT INTO projects (id, builder_id, source, crm_id, name, area, kind, price_rupees)
         VALUES (9, 1, 'https://crm.example.com', '501', 'Old Copy', 'Baner', 'Villa', 100);
         INSERT INTO custom_fields (id, builder_id, name, kind, searchable)
         VALUES (3, 1, 'Lift', 'yes_no', 1);
         INSERT INTO project_fields (builder_id, project_id, field_id, value)
         VALUES (1, 4, 3, 'true');
         INSERT INTO leads (id, builder_id, name) VALUES (7, 1, 'Buyer 7'), (8, 2, 'Buyer 8');
         INSERT INTO site_visits
             (id, builder_id, lead_id, project_id, visit_date, visit_time, state)
         VALUES (5, 1, 7, 4, '2026-12-28', '11:00:00', 'booked'),
             (6, 1, 7, 9, '2026-12-29', '11:00:00', 'requested');
         INSERT INTO pending_visits (builder_id, lead_id, project_id, visit_date, visit_time,
             proposed_at, last_message_id)
         VALUES (1, 7, 4, '2026-12-30', '12:00:00', '2026-12-22T14:00:00', 10);
         INSERT INTO alerts (id, builder_id, lead_id, visit_id, reason, summary, created_at,
             done_at)
         VALUES (6, 1, 7, 5, 'visit_booked', 'Old alert', '2026-12-20T10:00:00', '2026-12-21T10:00:00'),
             (7, 2, 8, NULL, 'upset', 'Other alert', '2026-12-20T10:00:00', NULL);
         INSERT INTO campaigns (id, builder_id, code, name, source, starts_on, project_id,
             spend_rupees)
         VALUES (2, 1, 'old', 'Old ad', 'Google', '2026-12-01', 5, 900);
         INSERT INTO lead_campaigns (builder_id, lead_id, first_id, latest_id, latest_at)
         VALUES (1, 7, 2, 2, '2026-12-20T10:00:00');
         INSERT INTO sales (id, builder_id, lead_id, project_id, sold_on, price_rupees,
             created_by, created_at, undone_by, undone_at)
         VALUES (3, 1, 7, 4, '2026-12-21', 77, 1, '2026-12-21T10:00:00', 1, '2026-12-22T10:00:00'),
             (4, 1, 7, 5, '2026-12-22', NULL, 1, '2026-12-22T10:00:00', NULL, NULL);"
            .to_string(),
    )
    .await;
    let mut before = vec![];
    let tables = [
        "projects",
        "leads",
        "site_visits",
        "pending_visits",
        "alerts",
        "sales",
        "campaigns",
        "lead_campaigns",
        "custom_fields",
        "users",
    ];
    for table in tables {
        before.push(count(&format!("SELECT COUNT(*) FROM {table}")).await);
    }

    for file in &files[new..] {
        run(std::fs::read_to_string(file).unwrap()).await;
    }

    for (table, before) in tables.into_iter().zip(before) {
        let after = count(&format!("SELECT COUNT(*) FROM {table}")).await;
        assert_eq!(after, before, "{table}");
    }
    let broken = "SELECT COUNT(*) FROM pragma_foreign_key_check";
    assert_eq!(count(broken).await, 0);
    assert_eq!(count("SELECT COUNT(*) FROM units").await, 4);
    let store = crate::sqlite::Database::of(pool.clone()).builder(1);
    let flat = project(&store, "Old Flat").await;
    assert_eq!((flat.id, flat.kind), (4, ProjectType::Apartment));
    assert_eq!(flat.possession_date, "2027-05-01".parse().ok());
    assert_eq!(flat.stage, None); // nobody told us, so we don't guess
    let unit = &flat.units[0];
    assert_eq!((unit.id, unit.price_from), (4, 8_845_000));
    assert_eq!((unit.bhk, unit.size_sqft), (Some(2), Some(1000)));
    assert_eq!(unit.features.len(), 1);
    let shop = project(&store, "Old Shop").await;
    assert_eq!(shop.units[0].status, Availability::SoldOut);
    let hidden = count("SELECT COUNT(*) FROM projects WHERE id = 6 AND NOT active").await;
    assert_eq!(hidden, 1);

    let lead = store.lead(7).await.unwrap().unwrap();
    assert_eq!(lead.visits.len(), 2);
    assert_eq!(lead.visits[0].unit, "2 BHK Flat");
    assert_eq!(lead.pending.unwrap().visit.unit_id, 4);
    assert_eq!(lead.projects, [4, 5, 9]);
    assert!(lead.sold && lead.alerts[0].done_at.is_some());
    assert_eq!(lead.origin.campaign.as_deref(), Some("Old ad"));
    let sales = store.sales(Some(7), None).await.unwrap();
    let kept: Vec<_> = sales.iter().map(|s| (s.id, s.unit.as_str())).collect();
    assert_eq!(kept, [(4, "Shop"), (3, "2 BHK Flat")]);
    assert_eq!(sales[1].undone_by.as_deref(), Some("Fake Staff"));
    assert!(store.settings().await.is_ok());
}
