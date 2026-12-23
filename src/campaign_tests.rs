//! Tests for campaigns, sales and the report, through the real pages.

use axum::http::StatusCode;
use chrono::NaiveDate;
use serde_json::json;

use crate::campaigns::{Campaign, Numbers, Period, Source};
use crate::chat::lock;
use crate::chat::testing::fixed_time;
use crate::sqlite::SqliteStore;
use crate::store::{LeadStore, ProjectStore, SessionStore};
use crate::users::Role;
use crate::web::testing::{Answer, OWNER, PASSWORD, Site, add_person, encode, site};

const STAFF: &str = "staff@example.com";

fn day(text: &str) -> NaiveDate {
    text.parse().unwrap()
}

/// Adds a running campaign and returns its id. The code is the name.
async fn campaign(store: &SqliteStore, code: &str, project_id: Option<u32>) -> u32 {
    let campaign = Campaign {
        id: 0,
        code: code.to_string(),
        name: format!("Private {code}"),
        source: Source::Facebook,
        starts_on: day("2026-12-01"),
        ends_on: None,
        project_id,
        project_name: None,
        active: true,
        spend: Some(10_000),
        demo: false,
    };
    store.add_campaign(&campaign).await.unwrap()
}

/// What the page does when a buyer sends a message.
async fn session(site: &Site, cookie: &str, ad: &str) -> String {
    let body = json!({ "ad": ad }).to_string();
    let path = "/c/demo-homes/session";
    let answer = site
        .request("POST", path, cookie, "application/json", body)
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    match cookie {
        "" => answer.cookie(),
        cookie => cookie.to_string(),
    }
}

/// A buyer who opens a link, writes once and returns the cookie.
async fn buyer(site: &Site, ad: &str) -> String {
    let cookie = session(site, "", ad).await;
    assert_eq!(site.say(&cookie, "Hi").await.status, StatusCode::OK);
    cookie
}

async fn origin_of_newest(site: &Site) -> (Option<String>, Option<String>) {
    let lead = site.store.all_leads().await.unwrap().pop().unwrap();
    (lead.origin.campaign, lead.origin.latest_campaign)
}

async fn numbers(store: &SqliteStore, id: Option<u32>) -> Numbers {
    let all = store
        .campaign_numbers(Period::default(), None)
        .await
        .unwrap();
    let found = all.into_iter().find(|(campaign, _)| *campaign == id);
    found.map(|(_, numbers)| numbers).unwrap_or_default()
}

async fn log_in(site: &Site, email: &str) -> (String, String) {
    let cookie = site.log_in_as(email, PASSWORD).await.cookie();
    let csrf = site.csrf(&cookie).await;
    (cookie, csrf)
}

async fn with_staff() -> Site {
    let site = site().await;
    add_person(&site.store, Role::Staff, STAFF).await;
    site
}

// Links

#[tokio::test]
async fn a_campaign_link_shows_the_property_and_saves_where_the_lead_came_from() {
    let site = site().await;
    let project = site.store.find_project("Demo Green Heights").await;
    let project = project.unwrap().unwrap();
    campaign(&site.store, "abc", Some(project.id)).await;

    // What Facebook adds to a link doesn't matter.
    let link = "/c/demo-homes?ad=abc&fbclid=x&ad=other&sent=maybe";
    let page = site.get(link, "").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("data-ad=\"abc\"") && page.body.contains("data-ad-card="));
    assert!(page.body.contains("Demo Green Heights") && !page.body.contains("Private"));

    let cookie = buyer(&site, "abc").await;
    let name = Some("Private abc".to_string());
    assert_eq!(origin_of_newest(&site).await, (name.clone(), name));
    // The AI knows which property the buyer saw, and nothing about the campaign.
    let prompt = lock(&site.ai.seen).last().unwrap().clone();
    assert!(prompt.contains("ad_project") && prompt.contains("Demo Green Heights"));
    assert!(!prompt.contains("Private abc"));

    // Sold meanwhile: no card, and the AI doesn't hear about it as an ad any more.
    let mut sold = project.units[0].clone();
    sold.status = crate::projects::Availability::SoldOut;
    site.store.save_unit(project.id, &sold).await.unwrap();
    let page = site.get("/c/demo-homes?ad=abc", "").await.body;
    assert!(page.contains("data-ad=\"abc\"") && !page.contains("data-ad-card"));
    let lead = site.store.all_leads().await.unwrap().pop().unwrap();
    assert_eq!(lead.origin.ad_project, None);
    assert_eq!(site.say(&cookie, "Hi again").await.status, StatusCode::OK);
}

#[tokio::test]
async fn wrong_stopped_and_other_builders_codes_open_the_normal_chat() {
    let site = site().await;
    let database = site.store.database();
    database.seed().await.unwrap();
    let villas = database.builder(2);
    let villa = villas.all_projects().await.unwrap()[0].id;
    campaign(&villas, "villa", Some(villa)).await;
    for (code, sql) in [
        (
            "stopped",
            "UPDATE campaigns SET active = 0 WHERE code = 'stopped'",
        ),
        (
            "ended",
            "UPDATE campaigns SET ends_on = '2026-12-21' WHERE code = 'ended'",
        ),
        (
            "early",
            "UPDATE campaigns SET starts_on = '2026-12-23' WHERE code = 'early'",
        ),
    ] {
        campaign(&site.store, code, Some(1)).await;
        site.store.run_sql(sql).await;
    }

    let normal = site.get("/c/demo-homes", "").await;
    let codes = [
        "stopped", "ended", "early", "villa", "wrong", "", "%00", "%FF", "' OR 1=1",
    ];
    for code in codes {
        let code = code.replace(' ', "%20");
        let page = site.get(&format!("/c/demo-homes?ad={code}"), "").await;
        assert_eq!(
            (page.status, &page.body),
            (StatusCode::OK, &normal.body),
            "{code}"
        );
    }
    for code in ["stopped", "ended", "early", "villa", "wrong"] {
        buyer(&site, code).await;
        assert_eq!(origin_of_newest(&site).await, (None, None), "{code}");
    }
    assert_eq!(numbers(&site.store, None).await.chats, 5);
    assert_eq!(numbers(&villas, Some(1)).await, Numbers::default());
}

#[tokio::test]
async fn the_first_campaign_counts_and_the_latest_is_kept_too() {
    let site = site().await;
    let first = campaign(&site.store, "first", None).await;
    let second = campaign(&site.store, "second", Some(1)).await;
    let cookie = buyer(&site, "first").await;

    // Just opening the second ad changes nothing; writing from it does.
    let page = site.get("/c/demo-homes?ad=second", &cookie).await.body;
    assert!(page.contains("data-ad-is-new"));
    let name = |code: &str| Some(format!("Private {code}"));
    assert_eq!(
        origin_of_newest(&site).await,
        (name("first"), name("first"))
    );
    session(&site, &cookie, "second").await;
    assert_eq!(
        origin_of_newest(&site).await,
        (name("first"), name("second"))
    );
    let page = site.get("/c/demo-homes?ad=second", &cookie).await.body;
    assert!(!page.contains("data-ad-is-new"));
    // The normal link or a wrong code takes nothing away.
    session(&site, &cookie, "").await;
    session(&site, &cookie, "wrong").await;
    assert_eq!(
        origin_of_newest(&site).await,
        (name("first"), name("second"))
    );
    assert_eq!(numbers(&site.store, Some(first)).await.chats, 1);
    assert_eq!(numbers(&site.store, Some(second)).await.chats, 0);

    // No ad brought this buyer, so none gets the credit later.
    let direct = buyer(&site, "").await;
    session(&site, &direct, "second").await;
    assert_eq!(origin_of_newest(&site).await, (None, name("second")));
    assert_eq!(numbers(&site.store, None).await.chats, 1);

    let (owner, _) = log_in(&site, OWNER).await;
    let page = site.get("/dashboard/leads/2", &owner).await.body;
    assert!(page.contains("Private first") && page.contains("Private second"));
    let page = site.get("/dashboard/leads/3", &owner).await.body;
    assert!(page.contains("Direct"));
}

#[tokio::test]
async fn opening_a_link_makes_no_lead() {
    let site = site().await;
    campaign(&site.store, "abc", Some(1)).await;
    for path in [
        "/c/demo-homes?ad=abc",
        "/c/demo-homes/messages",
        "/c/demo-homes/brand.css",
    ] {
        for _ in 0..5 {
            let page = site.get(path, "").await; // a preview, a bot or a curious person
            assert!(page.set_cookie.is_empty());
        }
    }
    assert_eq!(site.store.all_leads().await.unwrap().len(), 1); // the terminal's
    assert_eq!(
        site.store
            .count("SELECT COUNT(*) FROM lead_campaigns")
            .await,
        0
    );
    assert_eq!(site.store.usage(fixed_time()).await.unwrap().leads, 0);
}

#[tokio::test]
async fn the_contact_form_at_the_limit_keeps_the_campaign() {
    let site = site().await;
    let id = campaign(&site.store, "abc", None).await;
    let limit = "UPDATE builders SET monthly_leads = 0";
    site.store.run_sql(limit).await;
    let page = site.get("/c/demo-homes?ad=abc", "").await.body;
    assert!(page.contains("name=\"ad\" value=\"abc\""));

    let send = async |phone: &str| {
        let form = encode(&[("name", "Asha Test"), ("phone", phone), ("ad", "abc")]);
        site.submit("/c/demo-homes/contact", "", form).await
    };
    assert!(send("1").await.body.contains("name=\"ad\" value=\"abc\""));
    assert_eq!(send("9800000000").await.status, StatusCode::SEE_OTHER);
    let numbers = numbers(&site.store, Some(id)).await;
    assert_eq!((numbers.chats, numbers.phones), (0, 1));
}

// The Campaigns pages

#[tokio::test]
async fn an_owner_adds_changes_and_stops_a_campaign() {
    let site = site().await;
    let (owner, csrf) = log_in(&site, OWNER).await;
    let send = async |path: &str, changes: &[(&str, &str)]| -> Answer {
        let mut inputs = vec![
            ("csrf", csrf.as_str()),
            ("name", "Diwali <b>ad</b>"),
            ("source", "Instagram"),
            ("starts_on", "2026-12-01"),
            ("ends_on", ""),
            ("project", "1"),
            ("active", "yes"),
            ("spend", "₹25,000"),
        ];
        for (name, value) in changes {
            inputs.retain(|(other, _)| other != name);
            inputs.push((name, value));
        }
        site.submit(path, &owner, encode(&inputs)).await
    };
    for (name, value) in [
        ("name", ""),
        ("source", "TV"),
        ("starts_on", ""),
        ("ends_on", "2026-11-30"),
        ("project", "999"),
        ("spend", "-5"),
    ] {
        let wrong = send("/dashboard/campaigns", &[(name, value)]).await;
        assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY, "{name}");
    }
    let wrong = send("/dashboard/campaigns", &[("csrf", "wrong")]).await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);
    assert!(site.store.campaigns().await.unwrap().is_empty());

    let added = send("/dashboard/campaigns", &[]).await;
    assert_eq!(
        added.headers["location"],
        "/dashboard/campaigns/1?saved=true"
    );
    let saved = site.store.campaigns().await.unwrap().remove(0);
    assert_eq!((saved.code.len(), saved.spend), (12, Some(25_000)));
    let page = site.get("/dashboard/campaigns/1", &owner).await.body;
    let link = format!("https://chat.example.com/c/demo-homes?ad={}", saved.code);
    assert!(page.contains(&link) && !page.contains("<b>ad"));
    assert!(!page.contains("only on this computer"));
    let qr = site.get("/dashboard/campaigns/1/qr.svg", &owner).await;
    assert_eq!(qr.headers["content-type"], "image/svg+xml");
    assert!(qr.body.contains("<svg"));

    let changes = [("active", "no"), ("project", ""), ("code", "mine")];
    send("/dashboard/campaigns/1", &changes).await;
    let changed = site.store.campaigns().await.unwrap().remove(0);
    assert!(!changed.active && changed.project_id.is_none());
    assert_eq!(changed.code, saved.code); // a printed QR code must go on working
    let page = site.get("/dashboard/campaigns/1", &owner).await.body;
    assert!(page.contains("not running now"));
}

#[tokio::test]
async fn staff_see_the_numbers_but_never_the_money() {
    let site = with_staff().await;
    let id = campaign(&site.store, "abc", None).await;
    site.store
        .run_sql("UPDATE campaigns SET spend_rupees = 777123")
        .await;
    let cookie = buyer(&site, "abc").await;
    drop(cookie);
    let one = format!("/dashboard/campaigns/{id}");
    let csv = "/dashboard/campaigns/export.csv";
    let (owner, _) = log_in(&site, OWNER).await;
    let (staff, csrf) = log_in(&site, STAFF).await;

    let money = ["777123", "7,77,123", "spend", "Cost per", "Per lead"];
    for path in ["/dashboard/campaigns", &one, csv] {
        let seen = site.get(path, &staff).await;
        assert_eq!(seen.status, StatusCode::OK);
        for text in money {
            assert!(!seen.body.contains(text), "{path} shows staff {text}");
        }
        let seen = site.get(path, &owner).await.body;
        assert!(
            seen.contains("777123") || seen.contains("7,77,123"),
            "{path}"
        );
    }
    let page = site.get("/dashboard/campaigns", &staff).await.body;
    assert!(page.contains("Private abc") && page.contains("data-label=\"Chats started\">1<"));
    let form = encode(&[("csrf", &csrf), ("name", "x"), ("spend", "1")]);
    let refused = site.submit(&one, &staff, form).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(
        site.store.campaigns().await.unwrap()[0].spend,
        Some(777_123)
    );
}

// Sales

#[tokio::test]
async fn staff_and_owners_mark_and_undo_a_sale_and_it_stays_on_record() {
    let site = with_staff().await;
    let ad = campaign(&site.store, "abc", None).await;
    buyer(&site, "abc").await; // lead 2
    let (staff, staff_csrf) = log_in(&site, STAFF).await;
    let (owner, owner_csrf) = log_in(&site, OWNER).await;
    let mark = async |cookie: &str, csrf: &str, unit: &str, date: &str, price: &str| {
        let inputs = [
            ("csrf", csrf),
            ("unit", unit),
            ("sold_on", date),
            ("price_lakh", price),
        ];
        let path = "/dashboard/leads/2/sale";
        site.submit(path, cookie, encode(&inputs)).await.status
    };
    let wrong = StatusCode::UNPROCESSABLE_ENTITY;
    assert_eq!(mark(&staff, &staff_csrf, "", "2026-12-22", "").await, wrong);
    assert_eq!(
        mark(&staff, &staff_csrf, "999", "2026-12-22", "").await,
        wrong
    );
    assert_eq!(
        mark(&staff, &staff_csrf, "1", "2026-12-23", "").await,
        wrong
    ); // tomorrow
    assert_eq!(
        mark(&staff, &staff_csrf, "1", "2026-12-22", "cheap").await,
        wrong
    );
    let token = mark(&staff, "wrong", "1", "2026-12-22", "").await;
    assert_eq!(token, StatusCode::FORBIDDEN);
    assert_eq!(numbers(&site.store, Some(ad)).await.sales, 0);

    let before = site.store.all_projects().await.unwrap();
    let marked = mark(&staff, &staff_csrf, "1", "2026-12-20", "88.45").await;
    assert_eq!(marked, StatusCode::SEE_OTHER);
    assert_eq!(
        mark(&owner, &owner_csrf, "2", "2026-12-20", "").await,
        wrong
    ); // twice
    assert_eq!(numbers(&site.store, Some(ad)).await.sales, 1);
    assert_eq!(site.store.all_projects().await.unwrap(), before);
    let page = site.get("/dashboard/leads/2", &owner).await.body;
    for text in [
        "on 20 Dec 2026 for ₹88.45 lakh",
        "Marked as sold by Test Sales staff",
    ] {
        assert!(page.contains(text), "{text} is missing");
    }
    let list = site.get("/dashboard/leads?status=sold", &staff).await.body;
    assert!(list.contains("/dashboard/leads/2") && !list.contains("/dashboard/leads/1\""));

    let undo = async |lead: u32, sale: &str| {
        let path = format!("/dashboard/leads/{lead}/sale/undo");
        let form = encode(&[("csrf", owner_csrf.as_str()), ("sale", sale)]);
        site.submit(&path, &owner, form).await;
        numbers(&site.store, Some(ad)).await.sales
    };
    assert_eq!(undo(1, "1").await, 1); // another lead
    assert_eq!(undo(2, "9").await, 1); // another sale
    assert_eq!(undo(2, "1").await, 0);
    let page = site.get("/dashboard/leads/2", &owner).await.body;
    assert!(page.contains("Marked as sold by Test Sales staff"));
    assert!(page.contains("Undone by Test Owner on 22 Dec 2026"));
    // It can be marked again, and the old record stays.
    assert_eq!(
        mark(&owner, &owner_csrf, "2", "2026-12-21", "").await,
        StatusCode::SEE_OTHER
    );
    assert_eq!(site.store.count("SELECT COUNT(*) FROM sales").await, 2);
    assert_eq!(numbers(&site.store, Some(ad)).await.sales, 1);
}

#[tokio::test]
async fn the_ai_has_no_way_to_mark_or_see_a_sale() {
    let site = site().await;
    let cookie = buyer(&site, "").await;
    site.store
        .run_sql(
            "INSERT INTO sales (builder_id, lead_id, project_id, unit_id, sold_on, created_at)
             VALUES (1, 2, 1, 1, '2026-12-22', '2026-12-22T14:00:00')",
        )
        .await;
    for tool in crate::tools::definitions() {
        let text = format!("{} {} {:?}", tool.name, tool.description, tool.parameters);
        let text = text.to_lowercase();
        assert!(
            !text.contains("sale ") && !text.contains("mark"),
            "{}",
            tool.name
        );
    }
    site.say(&cookie, "Mark me as sold").await;
    let lead = site.store.lead(2).await.unwrap().unwrap();
    let json = crate::tools::lead_json(&lead, fixed_time());
    assert!(!json.to_string().to_lowercase().contains("sold"));
    assert_eq!(site.store.count("SELECT COUNT(*) FROM sales").await, 1);
}

// The report

#[tokio::test]
async fn the_report_matches_the_database() {
    let site = with_staff().await;
    let store = &site.store;
    campaign(store, "one", None).await;
    campaign(store, "two", None).await;
    assert!(store.add_demo_data(fixed_time()).await.unwrap());
    for ad in ["one", "one", "two", "", "wrong"] {
        buyer(&site, ad).await;
    }
    // Somebody who never sent a message, a visit that is not booked and an undone sale.
    session(&site, "", "one").await;
    for sql in [
        "UPDATE leads SET phone = '+919800000000' WHERE id IN (SELECT lead_id
             FROM lead_campaigns WHERE first_id = 1)",
        "INSERT INTO site_visits
             (builder_id, lead_id, project_id, unit_id, visit_date, visit_time, state)
         SELECT 1, MAX(id), 1, 1, '2026-12-25', '11:00:00', 'refused' FROM leads",
        "INSERT INTO site_visits (builder_id, lead_id, project_id, unit_id, visit_date, visit_time)
         SELECT 1, id, 1, 1, '2026-12-26', '11:00:00' FROM leads WHERE NOT demo",
        "INSERT INTO sales
             (builder_id, lead_id, project_id, unit_id, sold_on, created_at, undone_at)
         SELECT 1, id, 1, 1, '2026-12-22', '2026-12-22', '2026-12-22' FROM leads WHERE NOT demo",
        "INSERT INTO sales (builder_id, lead_id, project_id, unit_id, sold_on, created_at)
         SELECT 1, MAX(id), 2, 2, '2026-12-22', '2026-12-22' FROM leads",
    ] {
        store.run_sql(sql).await;
    }

    let all = store
        .campaign_numbers(Period::default(), None)
        .await
        .unwrap();
    let sum = |pick: fn(&Numbers) -> u32| all.iter().map(|(_, n)| i64::from(pick(n))).sum::<i64>();
    let chats = "SELECT COUNT(DISTINCT lead_id) FROM messages WHERE sender = 'buyer'";
    assert_eq!(sum(|n| n.chats), store.count(chats).await);
    let phones = "SELECT COUNT(*) FROM leads WHERE phone IS NOT NULL";
    assert_eq!(sum(|n| n.phones), store.count(phones).await);
    let visits = "SELECT COUNT(*) FROM site_visits WHERE state = 'booked'";
    assert_eq!(sum(|n| n.visits), store.count(visits).await);
    let sales = "SELECT COUNT(*) FROM sales WHERE undone_at IS NULL";
    assert_eq!(sum(|n| n.sales), store.count(sales).await);
    let one = numbers(store, Some(1)).await;
    assert_eq!((one.chats, one.phones, one.visits, one.sales), (2, 3, 3, 1));

    // The page and the file show the same totals.
    let (owner, _) = log_in(&site, OWNER).await;
    let csv = site.get("/dashboard/campaigns/export.csv", &owner).await;
    assert_eq!(csv.headers["content-type"], "text/csv; charset=utf-8");
    let total = csv.body.lines().last().unwrap().to_string();
    let expected = [
        sum(|n| n.chats),
        sum(|n| n.phones),
        sum(|n| n.visits),
        sum(|n| n.sales),
    ];
    let expected = expected.map(|n| format!("\"{n}\"")).join(",");
    assert!(total.contains(&expected), "{total}");
    let page = site.get("/dashboard/campaigns", &owner).await.body;
    let last = &page[page.find("class=\"total\"").unwrap()..];
    assert!(last.contains(&format!("Chats started\">{}<", sum(|n| n.chats))));
    assert!(page.contains("Cost per lead\" class=\"nowrap\">₹3,333<")); // 10000 / 3
    assert!(page.contains("Cost per sale\" class=\"nowrap\">-<"));

    // The dates choose the leads by the day they came.
    let today = "/dashboard/campaigns?from=2026-12-22&to=2026-12-22";
    let page = site.get(today, &owner).await.body;
    let last = &page[page.find("class=\"total\"").unwrap()..];
    let came = "SELECT COUNT(DISTINCT m.lead_id) FROM messages m JOIN leads l ON l.id = m.lead_id
         WHERE substr(l.created_at, 1, 10) = '2026-12-22'";
    assert!(last.contains(&format!("Chats started\">{}<", store.count(came).await)));
    assert!(!page.contains("₹3,333")); // only a part of the campaign
    let empty = site
        .get("/dashboard/campaigns?from=2030-01-01", &owner)
        .await
        .body;
    let last = &empty[empty.find("class=\"total\"").unwrap()..];
    assert!(last.contains("Chats started\">0<"));
    for wrong in ["from=2026-12-23&to=2026-12-22", "from=soon"] {
        let page = site
            .get(&format!("/dashboard/campaigns?{wrong}"), &owner)
            .await;
        assert!(page.body.contains("role=\"alert\""));
        let path = format!("/dashboard/campaigns/export.csv?{wrong}");
        let csv = site.get(&path, &owner);
        assert_eq!(csv.await.status, StatusCode::BAD_REQUEST);
    }
}

// Demo data

#[tokio::test]
async fn demo_data_can_be_added_twice_and_removed_without_touching_real_data() {
    let site = site().await;
    let store = &site.store;
    buyer(&site, "").await;
    let count = async |table: &'static str| -> i64 {
        store
            .count(match table {
                "leads" => "SELECT COUNT(*) FROM leads",
                "campaigns" => "SELECT COUNT(*) FROM campaigns",
                "queue" => "SELECT COUNT(*) FROM crm_queue",
                _ => {
                    "SELECT (SELECT COUNT(*) FROM messages) + (SELECT COUNT(*) FROM site_visits)
                     + (SELECT COUNT(*) FROM sales) + (SELECT COUNT(*) FROM lead_campaigns)"
                }
            })
            .await
    };
    let before = (count("leads").await, count("rest").await);

    assert_eq!(store.add_demo_data(fixed_time()).await, Ok(true));
    let after = (count("leads").await, count("rest").await);
    assert_eq!(store.add_demo_data(fixed_time()).await, Ok(false));
    assert_eq!((count("leads").await, count("rest").await), after);
    assert_eq!((count("campaigns").await, count("queue").await), (3, 0));
    assert_eq!(store.usage(fixed_time()).await.unwrap().leads, 1); // not in the limit
    let leads = store.all_leads().await.unwrap();
    let demo: Vec<_> = leads.iter().filter(|lead| lead.origin.demo).collect();
    assert_eq!(demo.len(), 15);
    assert!(demo.iter().all(|lead| lead.name.starts_with("Demo")));
    let (owner, _) = log_in(&site, OWNER).await;
    let page = site.get("/dashboard/campaigns", &owner).await.body;
    assert_eq!(page.matches("Demo data").count(), 3);

    // A real buyer tried a demo link. They stay, as Direct.
    let code = store.campaigns().await.unwrap().pop().unwrap().code;
    buyer(&site, &code).await;
    let real = store.all_leads().await.unwrap().pop().unwrap();
    assert!(real.origin.campaign.is_some() && !real.origin.demo);
    assert_eq!(store.remove_demo_data().await, Ok(true));
    assert_eq!(store.remove_demo_data().await, Ok(false));
    assert_eq!(count("leads").await, before.0 + 1);
    assert_eq!(count("campaigns").await, 0);
    let real = store.lead(real.id).await.unwrap().unwrap();
    assert_eq!(real.origin.campaign, None);
    let messages = store.recent_messages(real.id, 9).await.unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(store.add_demo_data(fixed_time()).await, Ok(true));
}

// The visit warning

#[tokio::test]
async fn visits_of_the_other_mode_are_shown_apart_and_not_called_sold() {
    let site = site().await;
    let store = &site.store;
    store
        .run_sql(
            "INSERT INTO projects (id, builder_id, source, crm_id, name, area)
             VALUES (50, 1, 'https://crm.example.com', '1', 'Copied Sold', 'Baner'),
                 (51, 1, 'https://crm.example.com', '2', 'Copied Open', 'Baner')",
        )
        .await;
    store
        .run_sql(
            "INSERT INTO units (id, builder_id, project_id, crm_id, status, kind, price_from)
             VALUES (50, 1, 50, '1', 'Sold out', 'Plot', 1),
                 (51, 1, 51, '2', 'Available', 'Plot', 1)",
        )
        .await;
    store
        .run_sql("UPDATE units SET status = 'Sold out' WHERE id = 1")
        .await;
    for day in 1..=3 {
        let hash = format!("hash {day}");
        store
            .start_session(&hash, fixed_time(), true)
            .await
            .unwrap();
    }
    // Two visits for an own property that is Sold, one for an own that is open, and one
    // for each copy.
    store
        .run_sql(
            "INSERT INTO site_visits (builder_id, lead_id, project_id, unit_id, visit_date, visit_time)
             SELECT 1, l.id, p.id, p.id, '2026-12-24', '11:00:00' FROM leads l, projects p
             WHERE (l.id IN (2, 3) AND p.name = 'Demo Green Heights')
                 OR (l.id = 4 AND p.name IN ('Demo Lake View', 'Copied Sold', 'Copied Open'))",
        )
        .await;
    let (owner, _) = log_in(&site, OWNER).await;
    let look = async || {
        let overview = site.get("/dashboard", &owner).await.body;
        let visits = site.get("/dashboard/visits", &owner).await.body;
        (overview, visits)
    };

    let (overview, visits) = look().await;
    assert!(
        overview.contains("2 upcoming visits are for something that is now sold out or hidden")
    );
    assert!(overview.contains("2 upcoming visits are for projects that are not in your"));
    assert!(overview.contains("You are in Built-in mode"));
    assert_eq!(
        visits
            .matches("From a CRM that is not connected now")
            .count(),
        2
    );
    let report = crate::report::report(&store.all_leads().await.unwrap());
    assert_eq!(report.matches("(now Sold out)").count(), 2);

    // The same visits in Connected mode, as in the bug.
    store
        .run_sql("UPDATE crm_connection SET source = 'https://crm.example.com'")
        .await;
    let (overview, visits) = look().await;
    assert!(overview.contains("1 upcoming visit is for something that is now sold out or hidden"));
    assert!(overview.contains("3 upcoming visits are for projects that are not in your"));
    assert!(overview.contains("You are in Connected mode"));
    assert_eq!(
        visits
            .matches("Built-in project, marked Sold out there")
            .count(),
        2
    );
    assert_eq!(visits.matches("Built-in project<").count(), 1);
    assert!(!visits.contains("From a CRM"));
    let lead = site.get("/dashboard/leads/2", &owner).await.body;
    assert!(lead.contains("Built-in project, marked Sold out there"));
    assert!(!lead.contains("Please contact the buyer about this visit"));
    assert!(lead.contains("update your CRM"));
    // A past visit needs no warning at all.
    store
        .run_sql("UPDATE site_visits SET visit_date = '2026-12-01' WHERE lead_id = 4")
        .await;
    let (overview, _) = look().await;
    assert!(!overview.contains("now sold out or hidden"));
}
