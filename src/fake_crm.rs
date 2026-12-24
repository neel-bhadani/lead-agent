//! A small pretend CRM to test the connector with. It is its own app with its own
//! database, port and key, and uses nothing from ours, so it also uses other names:
//! a property is a "unit" here, and its price is the "cost" in rupees.

use std::error::Error;
use std::str::FromStr;
use std::sync::Arc;

use askama::Template;
use axum::extract::{Form, Path, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{FromRow, SqliteConnection, SqlitePool};

use crate::token;
use crate::web::{add_security_headers, refuse_other_websites};

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS units (
    unit_id INTEGER PRIMARY KEY, title TEXT NOT NULL, category TEXT NOT NULL,
    flat_type TEXT, locality TEXT NOT NULL, cost INTEGER NOT NULL, carpet_sqft INTEGER,
    ready_by TEXT, stage TEXT NOT NULL CHECK (stage IN ('open', 'closed', 'blocked')),
    parking_slots INTEGER, has_garden INTEGER, project_name TEXT, project_kind TEXT,
    units_free INTEGER
);
CREATE TABLE IF NOT EXISTS contacts (
    contact_id INTEGER PRIMARY KEY, full_name TEXT NOT NULL, mobile TEXT, wants TEXT,
    wants_locality TEXT, wants_flat_type INTEGER, max_cost INTEGER, remarks TEXT
);
CREATE TABLE IF NOT EXISTS bookings (
    booking_id INTEGER PRIMARY KEY, contact_id INTEGER NOT NULL REFERENCES contacts,
    unit_id INTEGER NOT NULL REFERENCES units, on_date TEXT NOT NULL, at_time TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS notices (
    notice_id INTEGER PRIMARY KEY, contact_id INTEGER NOT NULL REFERENCES contacts,
    subject TEXT NOT NULL, details TEXT NOT NULL
);
-- The answer to every accepted request. The same id again gets the same answer.
CREATE TABLE IF NOT EXISTS requests (id TEXT PRIMARY KEY, answer TEXT NOT NULL);
";

/// 501 to 506 are in the old format: each is its own project. The others are the unit types
/// of one project.
const UNITS: &str = "
INSERT OR IGNORE INTO units (unit_id, title, category, flat_type, locality, cost, carpet_sqft,
    ready_by, stage, parking_slots, has_garden) VALUES
    (501, 'Fake Lotus Heights', 'Flat', '2 BHK', 'Baner', 8845000, 1080, '2027-08-31', 'open', 1, NULL),
    (502, 'Fake Banyan Court', 'Flat', '3 BHK', 'Baner', 13250000, 1520, '2027-11-30', 'open', 2, 0),
    (503, 'Fake Peacock Villa', 'Villa', '4 BHK', 'Baner', 28500000, 3000, '2027-03-31', 'open', 2, 1),
    (504, 'Fake Sunset Plot', 'Plot', NULL, 'Talegaon', 6200000, 2200, NULL, 'open', NULL, NULL),
    (505, 'Fake Corner Shop', 'Shop', NULL, 'Hinjewadi', 7800000, 420, '2027-02-28', 'closed', NULL, NULL),
    (506, 'Fake Cloud Office', 'Office', NULL, 'Baner', 17500000, 1300, '2027-10-31', 'blocked', 5, NULL);
INSERT OR IGNORE INTO units (unit_id, title, category, flat_type, locality, cost, carpet_sqft,
    ready_by, stage, project_name, project_kind, units_free) VALUES
    (511, 'River Town 2 BHK', 'Flat', '2 BHK', 'Kharadi', 9150000, 1040, '2028-03-31', 'open',
        'Fake River Town', 'Mixed use', 8),
    (512, 'River Town 3 BHK', 'Flat', '3 BHK', 'Kharadi', 12900000, 1460, '2028-03-31', 'open',
        'Fake River Town', 'Mixed use', 3),
    (513, 'River Town shop', 'Shop', NULL, 'Kharadi', 6400000, 380, '2028-03-31', 'open',
        'Fake River Town', 'Mixed use', 2),
    (514, 'River Town 1 BHK', 'Flat', '1 BHK', 'Kharadi', 5600000, 640, '2028-03-31', 'closed',
        'Fake River Town', 'Mixed use', 0);
";

pub struct FakeCrm {
    pool: SqlitePool,
    key_hash: String,
}

impl FakeCrm {
    pub async fn open(url: &str, key: &str) -> Result<Self, Box<dyn Error>> {
        if key.trim().is_empty() {
            return Err("FAKE_CRM_API_KEY is missing. Add any made-up key to .env.".into());
        }
        let options = SqliteConnectOptions::from_str(url)?.create_if_missing(true);
        let pool = SqlitePool::connect_with(options).await?;
        sqlx::raw_sql(TABLES).execute(&pool).await?;
        // A fake-crm.db from before there were projects.
        for (name, add) in [
            (
                "project_name",
                "ALTER TABLE units ADD COLUMN project_name TEXT",
            ),
            (
                "project_kind",
                "ALTER TABLE units ADD COLUMN project_kind TEXT",
            ),
            (
                "units_free",
                "ALTER TABLE units ADD COLUMN units_free INTEGER",
            ),
        ] {
            let there = "SELECT EXISTS (SELECT 1 FROM pragma_table_info('units') WHERE name = ?)";
            let there: bool = sqlx::query_scalar(there)
                .bind(name)
                .fetch_one(&pool)
                .await?;
            if !there {
                sqlx::raw_sql(add).execute(&pool).await?;
            }
        }
        sqlx::raw_sql(UNITS).execute(&pool).await?;
        Ok(Self {
            pool,
            key_hash: token::hash(key.trim()),
        })
    }
}

type App = State<Arc<FakeCrm>>;

pub fn router(crm: FakeCrm) -> Router {
    let crm = Arc::new(crm);
    let api = Router::new()
        .route("/units", get(units))
        .route("/units/{id}", get(unit))
        .route("/contacts", post(add_contact))
        .route("/contacts/{id}", axum::routing::patch(change_contact))
        .route("/bookings", post(add_booking))
        .route("/notices", post(add_notice))
        .layer(middleware::from_fn_with_state(crm.clone(), check_key));
    let pages = Router::new()
        .route("/", get(show))
        .route("/units/{id}/stage", post(change_stage))
        .route(
            "/fake-crm.css",
            get(|| async {
                let css = concat!(
                    include_str!("../frontend/src/theme/tokens.css"),
                    include_str!("../static/fake-crm.css")
                );
                ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], css)
            }),
        )
        .layer(middleware::from_fn(refuse_other_websites))
        .layer(middleware::from_fn(add_security_headers));
    pages.nest("/api", api).with_state(crm)
}

async fn check_key(State(crm): App, request: Request, next: Next) -> Response {
    let key = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "));
    if key.is_some_and(|key| token::hash(key) == crm.key_hash) {
        next.run(request).await
    } else {
        Problem(StatusCode::UNAUTHORIZED, "wrong key").into_response()
    }
}

struct Problem(StatusCode, &'static str);

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<sqlx::Error> for Problem {
    fn from(error: sqlx::Error) -> Self {
        if let sqlx::Error::Database(error) = &error
            && (error.is_foreign_key_violation() || error.is_check_violation())
        {
            return Self(StatusCode::BAD_REQUEST, "unknown contact or unit");
        }
        eprintln!("The fake CRM's database had a problem.");
        Self(StatusCode::INTERNAL_SERVER_ERROR, "database problem")
    }
}

const UNIT_JSON: &str = "SELECT json_object('unit_id', unit_id, 'title', title,
    'category', category, 'flat_type', flat_type, 'locality', locality, 'cost', cost,
    'carpet_sqft', carpet_sqft, 'ready_by', ready_by, 'stage', stage,
    'parking_slots', parking_slots, 'project_name', project_name,
    'project_kind', project_kind, 'units_free', units_free,
    'has_garden', json(CASE has_garden WHEN 1 THEN 'true' WHEN 0 THEN 'false' ELSE 'null' END))
    FROM units WHERE ?1 IS NULL OR unit_id = ?1 ORDER BY unit_id";

async fn load_units(crm: &FakeCrm, id: Option<u32>) -> Result<Vec<Value>, Problem> {
    let units: Vec<String> = sqlx::query_scalar(UNIT_JSON)
        .bind(id)
        .fetch_all(&crm.pool)
        .await?;
    Ok(units
        .iter()
        .filter_map(|unit| serde_json::from_str(unit).ok())
        .collect())
}

async fn units(State(crm): App) -> Result<Json<Value>, Problem> {
    Ok(Json(json!({ "data": load_units(&crm, None).await? })))
}

async fn unit(State(crm): App, Path(id): Path<u32>) -> Result<Json<Value>, Problem> {
    match load_units(&crm, Some(id)).await?.pop() {
        Some(unit) => Ok(Json(json!({ "data": unit }))),
        None => Err(Problem(StatusCode::NOT_FOUND, "no such unit")),
    }
}

/// Only known names are accepted. That proves that the connector really translates.
fn check_names(body: &Map<String, Value>, needed: &[&str], other: &[&str]) -> Result<(), Problem> {
    let known = |name: &String| needed.contains(&name.as_str()) || other.contains(&name.as_str());
    if !body.keys().all(known) {
        return Err(Problem(StatusCode::BAD_REQUEST, "unknown field"));
    }
    if !needed.iter().all(|name| body.contains_key(*name)) {
        return Err(Problem(StatusCode::BAD_REQUEST, "missing field"));
    }
    Ok(())
}

fn request_id(headers: &HeaderMap) -> Result<&str, Problem> {
    let id = headers
        .get("idempotency-key")
        .and_then(|id| id.to_str().ok());
    id.ok_or(Problem(
        StatusCode::BAD_REQUEST,
        "Idempotency-Key is missing",
    ))
}

/// The answer that this request id got before, if any.
async fn earlier_answer(tx: &mut SqliteConnection, id: &str) -> Result<Option<Value>, Problem> {
    let answer: Option<String> = sqlx::query_scalar("SELECT answer FROM requests WHERE id = ?")
        .bind(id)
        .fetch_optional(tx)
        .await?;
    Ok(answer.and_then(|answer| serde_json::from_str(&answer).ok()))
}

async fn remember(tx: &mut SqliteConnection, id: &str, answer: &Value) -> Result<(), Problem> {
    sqlx::query("INSERT INTO requests (id, answer) VALUES (?, ?)")
        .bind(id)
        .bind(answer.to_string())
        .execute(tx)
        .await?;
    Ok(())
}

type Body = Json<Map<String, Value>>;
const CONTACT_FIELDS: [&str; 6] = [
    "mobile",
    "wants",
    "wants_locality",
    "wants_flat_type",
    "max_cost",
    "remarks",
];

async fn add_contact(
    State(crm): App,
    headers: HeaderMap,
    Json(body): Body,
) -> Result<Json<Value>, Problem> {
    save_contact(&crm, &headers, None, body).await
}

async fn change_contact(
    State(crm): App,
    Path(id): Path<u32>,
    headers: HeaderMap,
    Json(body): Body,
) -> Result<Json<Value>, Problem> {
    save_contact(&crm, &headers, Some(id), body).await
}

async fn save_contact(
    crm: &FakeCrm,
    headers: &HeaderMap,
    id: Option<u32>,
    body: Map<String, Value>,
) -> Result<Json<Value>, Problem> {
    check_names(&body, &["full_name"], &CONTACT_FIELDS)?;
    let request_id = request_id(headers)?;
    let mut tx = crm.pool.begin_with("BEGIN IMMEDIATE").await?;
    if let Some(answer) = earlier_answer(&mut tx, request_id).await? {
        return Ok(Json(answer));
    }
    let id = match id {
        Some(id) => id,
        None => {
            sqlx::query_scalar("INSERT INTO contacts (full_name) VALUES ('') RETURNING contact_id")
                .fetch_one(&mut *tx)
                .await?
        }
    };
    let changed = sqlx::query(
        "UPDATE contacts SET full_name = ?2 ->> 'full_name',
             mobile = COALESCE(?2 ->> 'mobile', mobile),
             wants = COALESCE(?2 ->> 'wants', wants),
             wants_locality = COALESCE(?2 ->> 'wants_locality', wants_locality),
             wants_flat_type = COALESCE(?2 ->> 'wants_flat_type', wants_flat_type),
             max_cost = COALESCE(?2 ->> 'max_cost', max_cost),
             remarks = COALESCE(?2 ->> 'remarks', remarks)
         WHERE contact_id = ?1",
    )
    .bind(id)
    .bind(Value::Object(body).to_string())
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(Problem(StatusCode::NOT_FOUND, "no such contact"));
    }
    let answer = json!({ "data": { "contact_id": id } });
    remember(&mut tx, request_id, &answer).await?;
    tx.commit().await?;
    Ok(Json(answer))
}

async fn add_booking(
    State(crm): App,
    headers: HeaderMap,
    Json(body): Body,
) -> Result<Json<Value>, Problem> {
    check_names(&body, &["contact_id", "unit_id", "on_date", "at_time"], &[])?;
    let request_id = request_id(&headers)?;
    let mut tx = crm.pool.begin_with("BEGIN IMMEDIATE").await?;
    if let Some(answer) = earlier_answer(&mut tx, request_id).await? {
        return Ok(Json(answer));
    }
    let open: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM units WHERE unit_id = ? AND stage = 'open')",
    )
    .bind(body["unit_id"].as_i64())
    .fetch_one(&mut *tx)
    .await?;
    if !open {
        return Err(Problem(StatusCode::CONFLICT, "this unit is not open"));
    }
    let id: u32 = sqlx::query_scalar(
        "INSERT INTO bookings (contact_id, unit_id, on_date, at_time)
         VALUES (?, ?, ?, ?) RETURNING booking_id",
    )
    .bind(body["contact_id"].as_i64())
    .bind(body["unit_id"].as_i64())
    .bind(body["on_date"].as_str())
    .bind(body["at_time"].as_str())
    .fetch_one(&mut *tx)
    .await?;
    let answer = json!({ "data": { "booking_id": id } });
    remember(&mut tx, request_id, &answer).await?;
    tx.commit().await?;
    Ok(Json(answer))
}

async fn add_notice(
    State(crm): App,
    headers: HeaderMap,
    Json(body): Body,
) -> Result<Json<Value>, Problem> {
    check_names(&body, &["contact_id", "subject", "details"], &[])?;
    let request_id = request_id(&headers)?;
    let mut tx = crm.pool.begin_with("BEGIN IMMEDIATE").await?;
    if let Some(answer) = earlier_answer(&mut tx, request_id).await? {
        return Ok(Json(answer));
    }
    let id: u32 = sqlx::query_scalar(
        "INSERT INTO notices (contact_id, subject, details) VALUES (?, ?, ?) RETURNING notice_id",
    )
    .bind(body["contact_id"].as_i64())
    .bind(body["subject"].as_str())
    .bind(body["details"].as_str())
    .fetch_one(&mut *tx)
    .await?;
    let answer = json!({ "data": { "notice_id": id } });
    remember(&mut tx, request_id, &answer).await?;
    tx.commit().await?;
    Ok(Json(answer))
}

// The page for people

#[derive(FromRow)]
struct UnitRow {
    unit_id: u32,
    title: String,
    category: String,
    flat_type: Option<String>,
    locality: String,
    cost: i64,
    stage: String,
    project_name: Option<String>,
    units_free: Option<i64>,
}

#[derive(FromRow)]
struct ContactRow {
    contact_id: u32,
    full_name: String,
    mobile: Option<String>,
    wants: Option<String>,
    wants_locality: Option<String>,
    wants_flat_type: Option<i64>,
    max_cost: Option<i64>,
    remarks: Option<String>,
}

#[derive(FromRow)]
struct BookingRow {
    booking_id: u32,
    full_name: String,
    title: String,
    on_date: String,
    at_time: String,
}

#[derive(FromRow)]
struct NoticeRow {
    full_name: String,
    subject: String,
    details: String,
}

#[derive(Template)]
#[template(path = "fake_crm.html")]
struct Page {
    units: Vec<UnitRow>,
    contacts: Vec<ContactRow>,
    bookings: Vec<BookingRow>,
    notices: Vec<NoticeRow>,
}

async fn show(State(crm): App) -> Result<Response, Problem> {
    let page = Page {
        units: sqlx::query_as("SELECT * FROM units ORDER BY unit_id")
            .fetch_all(&crm.pool)
            .await?,
        contacts: sqlx::query_as("SELECT * FROM contacts ORDER BY contact_id DESC")
            .fetch_all(&crm.pool)
            .await?,
        bookings: sqlx::query_as(
            "SELECT * FROM bookings JOIN contacts USING (contact_id) JOIN units USING (unit_id)
             ORDER BY booking_id DESC",
        )
        .fetch_all(&crm.pool)
        .await?,
        notices: sqlx::query_as(
            "SELECT * FROM notices JOIN contacts USING (contact_id) ORDER BY notice_id DESC",
        )
        .fetch_all(&crm.pool)
        .await?,
    };
    match page.render() {
        Ok(html) => Ok(Html(html).into_response()),
        Err(_) => Err(Problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the page can't be shown",
        )),
    }
}

#[derive(Deserialize)]
struct StageForm {
    stage: String,
}

/// So that you can sell a unit just before a buyer confirms a visit.
async fn change_stage(
    State(crm): App,
    Path(id): Path<u32>,
    Form(form): Form<StageForm>,
) -> Result<Redirect, Problem> {
    sqlx::query("UPDATE units SET stage = ? WHERE unit_id = ?")
        .bind(form.stage)
        .bind(id)
        .execute(&crm.pool)
        .await?;
    Ok(Redirect::to("/"))
}

/// Helpers for tests in any file.
#[cfg(test)]
pub mod testing {
    use super::*;
    use crate::crm::{Connection, Mapping, SLOTS};
    use crate::projects::CustomField;
    use std::sync::atomic::{AtomicU8, Ordering};
    use tempfile::TempDir;

    pub const KEY: &str = "fake-crm-test-key";
    pub const FINE: u8 = 0;
    /// Every request gets a 503 and changes nothing.
    pub const DOWN: u8 = 1;
    /// Changes are saved, but then the answer is a 500.
    pub const LOSES_ANSWERS: u8 = 2;
    /// Reading one property gives an answer without a known status.
    pub const ODD_ANSWERS: u8 = 3;
    /// Every address is unknown, as after a change of the CRM.
    pub const ALL_UNKNOWN: u8 = 4;

    /// A running fake CRM on this computer.
    pub struct Running {
        pub url: String,
        pub trouble: Arc<AtomicU8>,
        pool: SqlitePool,
    }

    async fn make_trouble(
        State(trouble): State<Arc<AtomicU8>>,
        request: Request,
        next: Next,
    ) -> Response {
        let reading = request.method() == axum::http::Method::GET;
        let mode = trouble.load(Ordering::SeqCst);
        if mode == DOWN {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        if mode == ODD_ANSWERS && reading {
            let unit = json!({ "unit_id": 501, "title": "Fake Lotus Heights", "stage": "???",
                "category": "Flat", "locality": "Baner", "cost": 8845000 });
            return Json(json!({ "data": unit })).into_response();
        }
        if mode == ALL_UNKNOWN {
            return StatusCode::NOT_FOUND.into_response();
        }
        let answer = next.run(request).await;
        if mode == LOSES_ANSWERS && !reading {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        answer
    }

    impl Running {
        /// `port` 0 means any free port.
        pub async fn start(dir: &TempDir, port: u16) -> Self {
            let url = format!("sqlite://{}", dir.path().join("fake-crm.db").display());
            let crm = FakeCrm::open(&url, KEY).await.unwrap();
            let pool = crm.pool.clone();
            let trouble = Arc::new(AtomicU8::new(FINE));
            let app = router(crm).layer(middleware::from_fn_with_state(
                trouble.clone(),
                make_trouble,
            ));
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
                .await
                .unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move { axum::serve(listener, app).await });
            Self {
                url: format!("http://127.0.0.1:{port}/api"),
                trouble,
                pool,
            }
        }

        pub fn set(&self, trouble: u8) {
            self.trouble.store(trouble, Ordering::SeqCst);
        }

        pub async fn count(&self, table: &'static str) -> i64 {
            let sql = match table {
                "contacts" => "SELECT COUNT(*) FROM contacts",
                "bookings" => "SELECT COUNT(*) FROM bookings",
                _ => "SELECT COUNT(*) FROM notices",
            };
            sqlx::query_scalar(sql).fetch_one(&self.pool).await.unwrap()
        }

        /// The first value of a query, as text.
        pub async fn value(&self, sql: &'static str) -> String {
            sqlx::query_scalar(sql).fetch_one(&self.pool).await.unwrap()
        }

        pub async fn run_sql(&self, sql: &'static str) {
            sqlx::query(sql).execute(&self.pool).await.unwrap();
        }
    }

    /// What a builder would enter to use the fake CRM.
    pub fn connection(url: &str, fields: &[CustomField]) -> Connection {
        let id = |name: &str| fields.iter().find(|field| field.name == name).unwrap().id;
        Connection {
            connected: true,
            url: url.to_string(),
            mapping: Mapping {
                names: SLOTS
                    .iter()
                    .map(|slot| (slot.key.to_string(), slot.fake.to_string()))
                    .collect(),
                rupees: true,
                features: [
                    (id("Parking spaces"), "parking_slots".to_string()),
                    (id("Garden"), "has_garden".to_string()),
                ]
                .into(),
            },
            sync_ok: true,
            ..Connection::default()
        }
    }
}
