//! The SQLite version of `LeadStore`. All SQL lives here and in `migrations/`.

use std::collections::HashMap;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};
use sqlx::{FromRow, Sqlite, SqliteConnection, SqlitePool, Transaction};

mod campaigns;
mod crm;
mod demo;
mod platform;
mod users;

pub use campaigns::{NewSale, Sale};
pub use demo::DEMO_BUILDERS;
pub use platform::{Builder, Database, NewUser, Usage, User, month};
pub use users::PasswordReset;

use crate::projects::{
    Availability, CustomField, FAKE_FIELDS, Feature, FieldKind, FieldValue, Kind, Project,
    ProjectType, Stage, Unit, VILLA_FIELDS, fake_villas_and_plots, first_fake_projects,
    more_fake_projects, name_units,
};
use crate::settings::Settings;
use crate::store::{
    Alert, Answer, Booking, ChatMessage, Contact, FAKE_LEAD_ID, LastList, Lead, LeadStore,
    NewAlert, NewMessage, Origin, PendingVisit, ProjectStore, PropertyList, Requirements, Sender,
    SessionStore, SettingsStore, StoreError, Visit, VisitState,
};

/// A chat counts as open until nobody wrote for this long.
const OPEN_CHAT_HOURS: i64 = 24;

impl From<sqlx::Error> for StoreError {
    fn from(error: sqlx::Error) -> Self {
        Self(error.to_string())
    }
}

impl From<sqlx::migrate::MigrateError> for StoreError {
    fn from(error: sqlx::migrate::MigrateError) -> Self {
        Self(error.to_string())
    }
}

#[derive(FromRow)]
struct LeadRow {
    id: u32,
    name: String,
    contact_name: Option<String>,
    phone: Option<String>,
    area: Option<String>,
    property_type: Option<String>,
    bhk: Option<u8>,
    budget_rupees: Option<i64>,
    created_at: Option<NaiveDateTime>,
    last_message_at: Option<NaiveDateTime>,
    campaign: Option<String>,
    latest_campaign: Option<String>,
    ad_project: Option<String>,
    demo: bool,
    sold: bool,
}

#[derive(FromRow)]
struct AlertRow {
    id: u32,
    lead_id: u32,
    reason: String,
    summary: String,
    created_at: NaiveDateTime,
    done_at: Option<NaiveDateTime>,
    project_id: Option<u32>,
}

#[derive(FromRow)]
struct PendingRow {
    lead_id: u32,
    project_id: u32,
    unit_id: u32,
    name: String,
    status: String,
    visit_date: NaiveDate,
    visit_time: NaiveTime,
    proposed_at: NaiveDateTime,
    shown: bool,
    answered: bool,
}

#[derive(FromRow)]
struct VisitRow {
    lead_id: u32,
    project_id: u32,
    unit_id: u32,
    name: String,
    status: String,
    state: String,
    list: String,
    visit_date: NaiveDate,
    visit_time: NaiveTime,
}

#[derive(FromRow)]
struct MessageRow {
    id: u32,
    sender: String,
    body: String,
    sent_at: NaiveDateTime,
    client_id: Option<String>,
    reply_to: Option<u32>,
    cards: Option<String>,
}

fn to_message(row: MessageRow) -> ChatMessage {
    ChatMessage {
        id: row.id,
        message: NewMessage {
            sender: if row.sender == "ai" {
                Sender::Ai
            } else {
                Sender::Buyer
            },
            text: row.body,
            sent_at: row.sent_at,
            client_id: row.client_id,
            reply_to: row.reply_to,
            // Unreadable cards are left out, so the chat still opens.
            cards: row
                .cards
                .and_then(|json| serde_json::from_str(&json).ok())
                .unwrap_or_default(),
        },
    }
}

#[derive(FromRow)]
struct ProjectRow {
    id: u32,
    name: String,
    #[sqlx(rename = "type")]
    kind: String,
    area: String,
    city: Option<String>,
    address: Option<String>,
    stage: Option<String>,
    possession_date: Option<NaiveDate>,
    rera: Option<String>,
    description: Option<String>,
    amenities: String,
    active: bool,
    demo: bool,
}

#[derive(FromRow)]
struct UnitRow {
    id: u32,
    project_id: u32,
    kind: String,
    bhk: Option<u8>,
    size_sqft: Option<u32>,
    price_from: i64,
    price_to: Option<i64>,
    units_left: Option<u32>,
    status: String,
}

#[derive(FromRow)]
struct FeatureRow {
    unit_id: u32,
    field_id: u32,
    name: String,
    kind: String,
    searchable: bool,
    value: String,
}

fn to_field(
    id: u32,
    name: String,
    kind: &str,
    searchable: bool,
    active: bool,
) -> Result<CustomField, StoreError> {
    let kind = FieldKind::from_key(kind)
        .ok_or_else(|| StoreError("a custom field has an unknown type".to_string()))?;
    Ok(CustomField {
        id,
        name,
        kind,
        searchable,
        active,
    })
}

fn to_state(key: &str) -> Result<VisitState, StoreError> {
    let mut states = VisitState::ALL.into_iter();
    states
        .find(|state| state.key() == key)
        .ok_or_else(|| StoreError("a visit has an unknown state".to_string()))
}

fn to_status(name: &str) -> Result<Availability, StoreError> {
    Availability::from_name(name)
        .ok_or_else(|| StoreError("a unit type has an unknown status".to_string()))
}

/// Turns "that name is already used" into false.
fn unless_duplicate<T>(result: Result<T, sqlx::Error>) -> Result<Option<T>, StoreError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn as_i64(rupees: u64) -> i64 {
    i64::try_from(rupees).unwrap_or(i64::MAX)
}

/// Adds a project, or changes the one with this id, and saves the unit types in it. Our own
/// projects have an empty `source`; copies from a CRM have its address and a CRM id.
/// Returns its id, or None if another one of our own has the same name.
async fn write_project(
    tx: &mut SqliteConnection,
    builder_id: u32,
    id: Option<u32>,
    source: &str,
    crm_id: Option<&str>,
    project: &Project,
) -> Result<Option<u32>, StoreError> {
    let amenities = serde_json::to_string(&project.amenities)
        .map_err(|_| StoreError("the amenities can't be saved".to_string()))?;
    let saved: Result<u32, _> = sqlx::query_scalar(
        "INSERT INTO projects (id, builder_id, source, crm_id, name, type, area, city, address,
             stage, possession_date, rera, description, amenities, active, demo)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (id) DO UPDATE SET name = excluded.name, type = excluded.type,
             area = excluded.area, city = excluded.city, address = excluded.address,
             stage = excluded.stage, possession_date = excluded.possession_date,
             rera = excluded.rera, description = excluded.description,
             amenities = excluded.amenities, active = excluded.active
         -- A copy can never replace one of our own, or the other way round. And nobody
         -- can replace another builder's project.
         WHERE projects.source = excluded.source
             AND projects.builder_id = excluded.builder_id
         RETURNING id",
    )
    .bind(id)
    .bind(builder_id)
    .bind(source)
    .bind(crm_id)
    .bind(&project.name)
    .bind(project.kind.name())
    .bind(&project.area)
    .bind(&project.city)
    .bind(&project.address)
    .bind(project.stage.map(|stage| stage.name()))
    .bind(project.possession_date)
    .bind(&project.rera)
    .bind(&project.description)
    .bind(amenities)
    .bind(project.active)
    .bind(project.demo)
    .fetch_one(&mut *tx)
    .await;
    let Some(id) = unless_duplicate(saved)? else {
        return Ok(None);
    };
    for unit in &project.units {
        write_unit(tx, builder_id, id, None, unit).await?;
    }
    Ok(Some(id))
}

/// Adds a unit type if its id is 0, or changes it. Also moves it to this project.
async fn write_unit(
    tx: &mut SqliteConnection,
    builder_id: u32,
    project_id: u32,
    crm_id: Option<&str>,
    unit: &Unit,
) -> Result<u32, StoreError> {
    // Nothing left means that it is sold out.
    let status = match (unit.status, unit.units_left) {
        (Availability::Available, Some(0)) => Availability::SoldOut,
        (status, _) => status,
    };
    let id: u32 = sqlx::query_scalar(
        "INSERT INTO units (id, builder_id, project_id, crm_id, kind, bhk, size_sqft,
             price_from, price_to, units_left, status)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (id) DO UPDATE SET project_id = excluded.project_id,
             kind = excluded.kind, bhk = excluded.bhk, size_sqft = excluded.size_sqft,
             price_from = excluded.price_from, price_to = excluded.price_to,
             units_left = excluded.units_left, status = excluded.status
         WHERE units.builder_id = excluded.builder_id
         RETURNING id",
    )
    .bind((unit.id > 0).then_some(unit.id))
    .bind(builder_id)
    .bind(project_id)
    .bind(crm_id)
    .bind(unit.kind.name())
    .bind(unit.bhk)
    .bind(unit.size_sqft)
    .bind(as_i64(unit.price_from))
    .bind(unit.price_to.map(as_i64))
    .bind(unit.units_left)
    .bind(status.name())
    .fetch_one(&mut *tx)
    .await?;

    // Values of switched off fields stay, so they are back when it is switched on.
    sqlx::query(
        "DELETE FROM unit_fields WHERE unit_id = ?1 AND builder_id = ?2
         AND field_id IN (SELECT id FROM custom_fields WHERE active AND builder_id = ?2)",
    )
    .bind(id)
    .bind(builder_id)
    .execute(&mut *tx)
    .await?;
    for feature in &unit.features {
        let value = serde_json::to_string(&feature.value)
            .map_err(|_| StoreError("a custom field can't be saved".to_string()))?;
        sqlx::query(
            "INSERT INTO unit_fields (builder_id, unit_id, field_id, value) VALUES (?, ?, ?, ?)",
        )
        .bind(builder_id)
        .bind(id)
        .bind(feature.field.id)
        .bind(value)
        .execute(&mut *tx)
        .await?;
    }
    Ok(id)
}

/// One builder's data. It can only be made with a builder id, by `Database::builder`,
/// and every query in this file and in crm.rs is limited to that id. A test checks it.
///
/// Cheap to clone: every clone shares the same database connections.
#[derive(Clone)]
pub struct SqliteStore {
    pool: SqlitePool,
    builder_id: u32,
}

impl SqliteStore {
    pub fn builder_id(&self) -> u32 {
        self.builder_id
    }

    /// Starts a transaction that may write from the start. A plain one can fail with
    /// "database is locked" if it reads first and writes later. If it is dropped before
    /// commit(), everything done with it is undone.
    async fn begin(&self) -> Result<Transaction<'static, Sqlite>, StoreError> {
        Ok(self.pool.begin_with("BEGIN IMMEDIATE").await?)
    }

    /// Turns the pending visit into a saved one, with its alert. Returns the id of the
    /// visit, or None if it was saved before.
    async fn save_visit(
        &self,
        lead_id: u32,
        visit: &Visit,
        alert: &NewAlert,
        state: VisitState,
    ) -> Result<Option<u32>, StoreError> {
        let mut tx = self.begin().await?;

        // The status is checked again here, because the builder may have changed it a
        // moment ago.
        let pending = sqlx::query(
            "DELETE FROM pending_visits
             WHERE builder_id = ?1 AND lead_id = ?2 AND visit_date = ?3 AND visit_time = ?4
             AND unit_id = (SELECT u.id FROM units u JOIN projects p ON p.id = u.project_id
                 WHERE u.id = ?5 AND u.status = 'Available' AND p.active AND p.builder_id = ?1
                 AND p.source = (SELECT source FROM crm_connection WHERE builder_id = ?1))",
        )
        .bind(self.builder_id)
        .bind(lead_id)
        .bind(visit.date)
        .bind(visit.time)
        .bind(visit.unit_id)
        .execute(&mut *tx)
        .await?;
        if pending.rows_affected() == 0 {
            return Err(StoreError(
                "that visit is not pending or not available".to_string(),
            ));
        }

        // One visit per project and day, also with another unit type. Only a visit that was
        // refused earlier may be tried again.
        let visit_id: Option<u32> = sqlx::query_scalar(
            "INSERT INTO site_visits
                 (builder_id, lead_id, project_id, unit_id, visit_date, visit_time, state)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7 WHERE NOT EXISTS (
                 SELECT 1 FROM site_visits WHERE builder_id = ?1 AND lead_id = ?2
                 AND project_id = ?3 AND visit_date = ?5 AND state <> 'refused')
             ON CONFLICT (lead_id, unit_id, visit_date) DO UPDATE
                 SET visit_time = excluded.visit_time, state = excluded.state
             RETURNING id",
        )
        .bind(self.builder_id)
        .bind(lead_id)
        .bind(visit.project_id)
        .bind(visit.unit_id)
        .bind(visit.date)
        .bind(visit.time)
        .bind(state.key())
        .fetch_optional(&mut *tx)
        .await?;
        let Some(visit_id) = visit_id else {
            return Ok(None);
        };

        let alert_id: i64 = sqlx::query_scalar(
            "INSERT INTO alerts (builder_id, lead_id, visit_id, reason, summary, created_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT (visit_id) DO UPDATE SET reason = excluded.reason,
                 summary = excluded.summary, created_at = excluded.created_at, done_at = NULL
             RETURNING id",
        )
        .bind(self.builder_id)
        .bind(lead_id)
        .bind(visit_id)
        .bind(&alert.reason)
        .bind(&alert.summary)
        .bind(alert.created_at)
        .fetch_one(&mut *tx)
        .await?;

        self.queue_visit(&mut tx, lead_id, visit_id).await?;
        self.queue_alert(&mut tx, lead_id, alert_id).await?;
        tx.commit().await?;
        Ok(Some(visit_id))
    }

    /// Adds the fake lead and projects of Demo Homes. Safe to run again: each group is
    /// added only once, so the builder's later changes are left alone.
    pub async fn seed_demo_homes(&self) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO leads (id, builder_id, name) VALUES (?, ?, ?)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(FAKE_LEAD_ID)
        .bind(self.builder_id)
        .bind("Test Buyer")
        .execute(&self.pool)
        .await?;

        if self.start_seed("first properties").await? {
            for project in first_fake_projects() {
                // Databases from before step 7 already have these; None is fine.
                self.save_project(None, &project).await?;
            }
        }
        if self.start_seed("six properties with features").await? {
            self.save_fake_fields(&FAKE_FIELDS).await?;
            for project in more_fake_projects(&self.custom_fields().await?) {
                self.save_project(None, &project).await?;
            }
        }
        Ok(())
    }

    /// The second fake builder: villas and plots, with its own look and questions.
    pub async fn seed_demo_villas(&self) -> Result<(), StoreError> {
        if self.start_seed("villas and plots").await? {
            self.save_settings(&Settings::demo_villas()).await?;
            self.save_fake_fields(&VILLA_FIELDS).await?;
            for project in fake_villas_and_plots(&self.custom_fields().await?) {
                self.save_project(None, &project).await?;
            }
        }
        Ok(())
    }

    async fn save_fake_fields(&self, fields: &[(&str, FieldKind, bool)]) -> Result<(), StoreError> {
        for (name, kind, searchable) in fields {
            let field = CustomField {
                id: 0,
                name: name.to_string(),
                kind: *kind,
                searchable: *searchable,
                active: true,
            };
            self.save_field(None, &field).await?;
        }
        Ok(())
    }

    /// Returns true the first time it is called with this name.
    pub async fn start_seed(&self, name: &str) -> Result<bool, StoreError> {
        let added = sqlx::query(
            "INSERT INTO seeds (builder_id, name) VALUES (?, ?) ON CONFLICT DO NOTHING",
        )
        .bind(self.builder_id)
        .bind(name)
        .execute(&self.pool)
        .await?;
        Ok(added.rows_affected() > 0)
    }

    /// The unit types of this builder without their features, by project. In all lists, also
    /// that of the mode that is not used now.
    async fn load_units(&self) -> Result<HashMap<u32, Vec<Unit>>, StoreError> {
        let rows: Vec<UnitRow> = sqlx::query_as(
            "SELECT id, project_id, kind, bhk, size_sqft, price_from, price_to, units_left, status
             FROM units WHERE builder_id = ? ORDER BY price_from, id",
        )
        .bind(self.builder_id)
        .fetch_all(&self.pool)
        .await?;
        let mut found: HashMap<u32, Vec<Unit>> = HashMap::new();
        for row in rows {
            found.entry(row.project_id).or_default().push(Unit {
                id: row.id,
                label: String::new(),
                kind: Kind::from_name(&row.kind)
                    .ok_or_else(|| StoreError("a unit type has an unknown type".to_string()))?,
                bhk: row.bhk,
                size_sqft: row.size_sqft,
                price_from: row.price_from.unsigned_abs(),
                price_to: row.price_to.map(i64::unsigned_abs),
                units_left: row.units_left,
                status: to_status(&row.status)?,
                features: vec![],
            });
        }
        for units in found.values_mut() {
            name_units(units);
        }
        Ok(found)
    }

    async fn load_projects(&self) -> Result<Vec<Project>, StoreError> {
        let rows: Vec<ProjectRow> = sqlx::query_as(
            "SELECT * FROM projects WHERE builder_id = ?1
             AND source = (SELECT source FROM crm_connection WHERE builder_id = ?1)
             ORDER BY name",
        )
        .bind(self.builder_id)
        .fetch_all(&self.pool)
        .await?;
        let mut units = self.load_units().await?;
        let rows_of_features: Vec<FeatureRow> = sqlx::query_as(
            "SELECT v.unit_id, v.field_id, f.name, f.kind, f.searchable, v.value
             FROM unit_fields v JOIN custom_fields f ON f.id = v.field_id
             WHERE v.builder_id = ? AND f.active ORDER BY f.id",
        )
        .bind(self.builder_id)
        .fetch_all(&self.pool)
        .await?;
        let mut features: HashMap<u32, Vec<Feature>> = HashMap::new();
        for row in rows_of_features {
            let value: FieldValue = serde_json::from_str(&row.value)
                .map_err(|_| StoreError("a custom field has an unreadable value".to_string()))?;
            features.entry(row.unit_id).or_default().push(Feature {
                field: to_field(row.field_id, row.name, &row.kind, row.searchable, true)?,
                value,
            });
        }

        let unknown = |what: &str| StoreError(format!("a project has an unknown {what}"));
        let mut projects = Vec::new();
        for row in rows {
            let mut units = units.remove(&row.id).unwrap_or_default();
            for unit in &mut units {
                unit.features = features.remove(&unit.id).unwrap_or_default();
            }
            projects.push(Project {
                id: row.id,
                name: row.name,
                kind: ProjectType::from_name(&row.kind).ok_or_else(|| unknown("type"))?,
                area: row.area,
                city: row.city,
                address: row.address,
                stage: match row.stage {
                    Some(stage) => Some(Stage::from_name(&stage).ok_or_else(|| unknown("status"))?),
                    None => None,
                },
                possession_date: row.possession_date,
                rera: row.rera,
                description: row.description,
                amenities: serde_json::from_str(&row.amenities)
                    .map_err(|_| unknown("list of amenities"))?,
                active: row.active,
                demo: row.demo,
                units,
            });
        }
        Ok(projects)
    }
}

impl SqliteStore {
    /// Loads one lead, or all of them if `lead_id` is None, oldest first.
    async fn load_leads(&self, lead_id: Option<u32>) -> Result<Vec<Lead>, StoreError> {
        let rows: Vec<LeadRow> = sqlx::query_as(
            "SELECT l.id, l.name, l.contact_name, l.phone, l.area, l.property_type, l.bhk,
                 l.budget_rupees, l.created_at, l.demo,
                 (SELECT MAX(sent_at) FROM messages WHERE lead_id = l.id) AS last_message_at,
                 EXISTS (SELECT 1 FROM sales s
                     WHERE s.lead_id = l.id AND s.undone_at IS NULL) AS sold,
                 first.name AS campaign, latest.name AS latest_campaign,
                 (SELECT p.name FROM projects p
                     WHERE p.id = latest.project_id AND p.active
                     AND EXISTS (SELECT 1 FROM units u
                         WHERE u.project_id = p.id AND u.status = 'Available')
                     AND p.source = (SELECT source FROM crm_connection WHERE builder_id = ?2)
                 ) AS ad_project
             FROM leads l LEFT JOIN lead_campaigns a ON a.lead_id = l.id
             LEFT JOIN campaigns first ON first.id = a.first_id
             LEFT JOIN campaigns latest ON latest.id = a.latest_id
             WHERE l.builder_id = ?2 AND (?1 IS NULL OR l.id = ?1) ORDER BY l.id",
        )
        .bind(lead_id)
        .bind(self.builder_id)
        .fetch_all(&self.pool)
        .await?;

        let visits: Vec<VisitRow> = sqlx::query_as(
            "SELECT v.lead_id, v.project_id, v.unit_id, p.name, v.state, v.visit_date, v.visit_time,
                 CASE WHEN p.active THEN u.status ELSE 'Hidden' END AS status,
                 CASE p.source
                     WHEN (SELECT source FROM crm_connection WHERE builder_id = ?2) THEN 'current'
                     WHEN '' THEN 'built-in' ELSE 'crm' END AS list
             FROM site_visits v JOIN projects p ON p.id = v.project_id
             JOIN units u ON u.id = v.unit_id
             WHERE v.builder_id = ?2 AND (?1 IS NULL OR v.lead_id = ?1)
             ORDER BY v.visit_date, v.visit_time",
        )
        .bind(lead_id)
        .bind(self.builder_id)
        .fetch_all(&self.pool)
        .await?;

        let answers: Vec<(u32, String, String)> = sqlx::query_as(
            "SELECT lead_id, question, answer FROM lead_answers
             WHERE builder_id = ?2 AND (?1 IS NULL OR lead_id = ?1) ORDER BY rowid",
        )
        .bind(lead_id)
        .bind(self.builder_id)
        .fetch_all(&self.pool)
        .await?;

        let alerts: Vec<AlertRow> = sqlx::query_as(
            "SELECT a.id, a.lead_id, a.reason, a.summary, a.created_at, a.done_at, v.project_id
             FROM alerts a LEFT JOIN site_visits v ON v.id = a.visit_id
             WHERE a.builder_id = ?2 AND (?1 IS NULL OR a.lead_id = ?1) ORDER BY a.id",
        )
        .bind(lead_id)
        .bind(self.builder_id)
        .fetch_all(&self.pool)
        .await?;

        // shown: the AI replied after the proposal.
        // answered: the buyer wrote again after the first such reply.
        let pending: Vec<PendingRow> = sqlx::query_as(
            "SELECT w.lead_id, w.project_id, w.unit_id, p.name,
                 -- After a change of mode, the other mode's projects are gone.
                 CASE WHEN p.active AND p.source = (SELECT source FROM crm_connection WHERE builder_id = ?2)
                     THEN u.status ELSE 'Hidden' END AS status,
                 w.visit_date, w.visit_time, w.proposed_at,
                 EXISTS (SELECT 1 FROM messages ai WHERE ai.lead_id = w.lead_id
                     AND ai.sender = 'ai' AND ai.id > w.last_message_id) AS shown,
                 EXISTS (SELECT 1 FROM messages buyer WHERE buyer.lead_id = w.lead_id
                     AND buyer.sender = 'buyer' AND buyer.id > (
                         SELECT MIN(ai.id) FROM messages ai WHERE ai.lead_id = w.lead_id
                         AND ai.sender = 'ai' AND ai.id > w.last_message_id)) AS answered
             FROM pending_visits w JOIN projects p ON p.id = w.project_id
             JOIN units u ON u.id = w.unit_id
             WHERE w.builder_id = ?2 AND (?1 IS NULL OR w.lead_id = ?1)",
        )
        .bind(lead_id)
        .bind(self.builder_id)
        .fetch_all(&self.pool)
        .await?;

        let links: Vec<(u32, u32)> = sqlx::query_as(
            "SELECT lead_id, project_id FROM lead_links
             WHERE builder_id = ?2 AND (?1 IS NULL OR lead_id = ?1) ORDER BY project_id",
        )
        .bind(lead_id)
        .bind(self.builder_id)
        .fetch_all(&self.pool)
        .await?;

        let labels: HashMap<u32, String> = self
            .load_units()
            .await?
            .into_values()
            .flatten()
            .map(|unit| (unit.id, unit.label))
            .collect();
        let label = |unit_id: u32| labels.get(&unit_id).cloned().unwrap_or_default();

        let mut leads: Vec<Lead> = rows
            .into_iter()
            .map(|row| Lead {
                id: row.id,
                name: row.name,
                contact: Contact {
                    name: row.contact_name,
                    phone: row.phone,
                },
                requirements: Requirements {
                    kind: row.property_type.as_deref().and_then(Kind::from_name),
                    area: row.area,
                    bhk: row.bhk,
                    budget: row.budget_rupees.map(i64::unsigned_abs),
                },
                answers: vec![],
                visits: vec![],
                pending: None,
                alerts: vec![],
                origin: Origin {
                    campaign: row.campaign,
                    latest_campaign: row.latest_campaign,
                    ad_project: row.ad_project,
                    demo: row.demo,
                },
                projects: vec![],
                sold: row.sold,
                created_at: row.created_at,
                last_message_at: row.last_message_at,
            })
            .collect();

        // Put each row with its own lead, like groupBy('lead_id') in Laravel.
        let positions: HashMap<u32, usize> =
            leads.iter().enumerate().map(|(i, l)| (l.id, i)).collect();
        for (lead_id, project_id) in links {
            if let Some(&i) = positions.get(&lead_id) {
                leads[i].projects.push(project_id);
            }
        }
        for (lead_id, question, answer) in answers {
            if let Some(&i) = positions.get(&lead_id) {
                leads[i].answers.push(Answer { question, answer });
            }
        }
        for row in visits {
            if let Some(&i) = positions.get(&row.lead_id) {
                leads[i].visits.push(Visit {
                    project_id: row.project_id,
                    project_name: row.name,
                    unit_id: row.unit_id,
                    unit: label(row.unit_id),
                    status: to_status(&row.status)?,
                    state: to_state(&row.state)?,
                    list: match row.list.as_str() {
                        "current" => PropertyList::Current,
                        "built-in" => PropertyList::BuiltIn,
                        _ => PropertyList::OtherCrm,
                    },
                    date: row.visit_date,
                    time: row.visit_time,
                });
            }
        }
        for row in alerts {
            if let Some(&i) = positions.get(&row.lead_id) {
                leads[i].alerts.push(Alert {
                    id: row.id,
                    reason: row.reason,
                    summary: row.summary,
                    created_at: row.created_at,
                    done_at: row.done_at,
                    project_id: row.project_id,
                });
            }
        }
        for row in pending {
            if let Some(&i) = positions.get(&row.lead_id) {
                leads[i].pending = Some(PendingVisit {
                    visit: Visit {
                        project_id: row.project_id,
                        state: VisitState::Requested,
                        list: PropertyList::Current,
                        project_name: row.name,
                        unit_id: row.unit_id,
                        unit: label(row.unit_id),
                        status: to_status(&row.status)?,
                        date: row.visit_date,
                        time: row.visit_time,
                    },
                    proposed_at: row.proposed_at,
                    shown: row.shown,
                    answered: row.answered,
                });
            }
        }
        Ok(leads)
    }
}

impl LeadStore for SqliteStore {
    async fn lead(&self, lead_id: u32) -> Result<Option<Lead>, StoreError> {
        Ok(self.load_leads(Some(lead_id)).await?.pop())
    }

    async fn all_leads(&self) -> Result<Vec<Lead>, StoreError> {
        self.load_leads(None).await
    }

    async fn save_contact(&self, lead_id: u32, contact: &Contact) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        sqlx::query("UPDATE leads SET contact_name = ?, phone = ? WHERE id = ? AND builder_id = ?")
            .bind(&contact.name)
            .bind(&contact.phone)
            .bind(lead_id)
            .bind(self.builder_id)
            .execute(&mut *tx)
            .await?;
        self.queue_lead(&mut tx, lead_id).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn propose_visit(
        &self,
        lead_id: u32,
        visit: &Visit,
        now: NaiveDateTime,
    ) -> Result<(), StoreError> {
        // REPLACE removes the lead's earlier pending visit, if there is one.
        let saved = sqlx::query(
            "REPLACE INTO pending_visits
                 (lead_id, builder_id, project_id, unit_id, visit_date, visit_time, proposed_at,
                  last_message_id)
             SELECT ?1, p.builder_id, p.id, u.id, ?2, ?3, ?4,
                 (SELECT COALESCE(MAX(id), 0) FROM messages WHERE lead_id = ?1)
             FROM units u JOIN projects p ON p.id = u.project_id
             WHERE u.id = ?5 AND u.status = 'Available' AND p.active AND p.builder_id = ?6
             AND p.source = (SELECT source FROM crm_connection WHERE builder_id = ?6)",
        )
        .bind(lead_id)
        .bind(visit.date)
        .bind(visit.time)
        .bind(now)
        .bind(visit.unit_id)
        .bind(self.builder_id)
        .execute(&self.pool)
        .await?;
        if saved.rows_affected() == 0 {
            return Err(StoreError("that unit type is not available".to_string()));
        }
        Ok(())
    }

    async fn save_answer(&self, lead_id: u32, answer: &Answer) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        sqlx::query(
            "INSERT INTO lead_answers (builder_id, lead_id, question, answer) VALUES (?, ?, ?, ?)
             ON CONFLICT (lead_id, question) DO UPDATE SET answer = excluded.answer
                 WHERE lead_answers.builder_id = excluded.builder_id",
        )
        .bind(self.builder_id)
        .bind(lead_id)
        .bind(&answer.question)
        .bind(&answer.answer)
        .execute(&mut *tx)
        .await?;
        self.queue_lead(&mut tx, lead_id).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn save_requirements(
        &self,
        lead_id: u32,
        wants: &Requirements,
    ) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        sqlx::query(
            "UPDATE leads SET property_type = ?, area = ?, bhk = ?, budget_rupees = ?
             WHERE id = ? AND builder_id = ?",
        )
        .bind(wants.kind.map(|kind| kind.name()))
        .bind(&wants.area)
        .bind(wants.bhk)
        .bind(wants.budget.map(as_i64))
        .bind(lead_id)
        .bind(self.builder_id)
        .execute(&mut *tx)
        .await?;
        self.queue_lead(&mut tx, lead_id).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn all_projects(&self) -> Result<Vec<Project>, StoreError> {
        self.load_projects().await
    }

    async fn add_interest(&self, lead_id: u32, project_id: u32) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO lead_projects (lead_id, project_id, builder_id) VALUES (?, ?, ?)
             ON CONFLICT DO NOTHING",
        )
        .bind(lead_id)
        .bind(project_id)
        .bind(self.builder_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn save_search_result(&self, lead_id: u32, found: bool) -> Result<u32, StoreError> {
        // The id of the buyer message being answered, so a retry doesn't count twice.
        let count = sqlx::query_scalar(
            "UPDATE leads SET
                 failed_searches = CASE
                     WHEN ?2 THEN 0
                     WHEN failed_search_message IS m.id THEN MAX(failed_searches, 1)
                     ELSE failed_searches + 1 END,
                 failed_search_message = CASE WHEN ?2 THEN NULL ELSE m.id END
             FROM (SELECT MAX(id) AS id FROM messages
                 WHERE lead_id = ?1 AND sender = 'buyer') AS m
             WHERE leads.id = ?1 AND leads.builder_id = ?3 RETURNING failed_searches",
        )
        .bind(lead_id)
        .bind(found)
        .bind(self.builder_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(count)
    }

    async fn last_list(&self, lead_id: u32) -> Result<LastList, StoreError> {
        // A list only counts as seen if a reply was saved for it.
        let (start, filter, seen) = sqlx::query_as(
            "SELECT list_start, list_filter,
                 EXISTS (SELECT 1 FROM messages WHERE reply_to = leads.list_message)
             FROM leads WHERE id = ? AND builder_id = ?",
        )
        .bind(lead_id)
        .bind(self.builder_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(LastList {
            start,
            filter,
            seen,
        })
    }

    async fn save_list(&self, lead_id: u32, start: u32, filter: &str) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE leads SET list_start = ?2, list_filter = ?3, list_message =
                 (SELECT MAX(id) FROM messages WHERE lead_id = ?1 AND sender = 'buyer')
             WHERE id = ?1 AND builder_id = ?4",
        )
        .bind(lead_id)
        .bind(start)
        .bind(filter)
        .bind(self.builder_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn custom_fields(&self) -> Result<Vec<CustomField>, StoreError> {
        let rows: Vec<(u32, String, String, bool, bool)> = sqlx::query_as(
            "SELECT id, name, kind, searchable, active FROM custom_fields
             WHERE builder_id = ? ORDER BY id",
        )
        .bind(self.builder_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(id, name, kind, searchable, active)| {
                to_field(id, name, &kind, searchable, active)
            })
            .collect()
    }

    async fn book_visit(
        &self,
        lead_id: u32,
        visit: &Visit,
        alert: &NewAlert,
    ) -> Result<Booking, StoreError> {
        let saved = self
            .save_visit(lead_id, visit, alert, VisitState::Booked)
            .await?;
        Ok(match saved {
            Some(_) => Booking::Booked,
            None => Booking::AlreadyBooked,
        })
    }

    async fn add_alert(&self, lead_id: u32, alert: &NewAlert) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        let saved = sqlx::query(
            "INSERT INTO alerts (builder_id, lead_id, reason, summary, created_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(self.builder_id)
        .bind(lead_id)
        .bind(&alert.reason)
        .bind(&alert.summary)
        .bind(alert.created_at)
        .execute(&mut *tx)
        .await?;
        self.queue_alert(&mut tx, lead_id, saved.last_insert_rowid())
            .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn mark_alert_done(&self, alert_id: u32, now: NaiveDateTime) -> Result<bool, StoreError> {
        let updated = sqlx::query(
            "UPDATE alerts SET done_at = ?
             WHERE id = ? AND builder_id = ? AND done_at IS NULL",
        )
        .bind(now)
        .bind(alert_id)
        .bind(self.builder_id)
        .execute(&self.pool)
        .await?;
        Ok(updated.rows_affected() > 0)
    }

    async fn add_message(&self, lead_id: u32, message: &NewMessage) -> Result<u32, StoreError> {
        let sender = match message.sender {
            Sender::Buyer => "buyer",
            Sender::Ai => "ai",
        };
        let cards = match message.cards.is_empty() {
            true => None,
            false => serde_json::to_string(&message.cards).ok(),
        };
        let id = sqlx::query_scalar(
            "INSERT INTO messages
                 (builder_id, lead_id, sender, body, sent_at, client_id, reply_to, cards)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
        )
        .bind(self.builder_id)
        .bind(lead_id)
        .bind(sender)
        .bind(&message.text)
        .bind(message.sent_at)
        .bind(&message.client_id)
        .bind(message.reply_to)
        .bind(cards)
        .fetch_one(&self.pool)
        .await?;
        Ok(id)
    }

    async fn find_message(
        &self,
        lead_id: u32,
        client_id: &str,
    ) -> Result<Option<(ChatMessage, Option<ChatMessage>)>, StoreError> {
        let message: Option<MessageRow> = sqlx::query_as(
            "SELECT * FROM messages WHERE builder_id = ? AND lead_id = ? AND client_id = ?",
        )
        .bind(self.builder_id)
        .bind(lead_id)
        .bind(client_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(message) = message.map(to_message) else {
            return Ok(None);
        };
        let reply: Option<MessageRow> = sqlx::query_as(
            "SELECT * FROM messages WHERE builder_id = ? AND lead_id = ? AND reply_to = ?",
        )
        .bind(self.builder_id)
        .bind(lead_id)
        .bind(message.id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(Some((message, reply.map(to_message))))
    }

    async fn recent_messages(
        &self,
        lead_id: u32,
        limit: u32,
    ) -> Result<Vec<ChatMessage>, StoreError> {
        let rows: Vec<MessageRow> = sqlx::query_as(
            "SELECT * FROM messages WHERE builder_id = ? AND lead_id = ? ORDER BY id DESC LIMIT ?",
        )
        .bind(self.builder_id)
        .bind(lead_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        // The query returns the newest first, so turn the list around.
        Ok(rows.into_iter().rev().map(to_message).collect())
    }
}

impl SettingsStore for SqliteStore {
    async fn settings(&self) -> Result<Settings, StoreError> {
        let (name, data): (String, Option<String>) = sqlx::query_as(
            "SELECT b.name, s.data FROM builders b LEFT JOIN settings s ON s.builder_id = b.id
             WHERE b.id = ? -- the builder_id",
        )
        .bind(self.builder_id)
        .fetch_one(&self.pool)
        .await?;
        match data {
            Some(data) => serde_json::from_str(&data)
                .map_err(|_| StoreError("the saved settings can't be read".to_string())),
            // Nothing was saved yet, so the name is the only thing we know.
            None => Ok(Settings {
                builder_name: name,
                ..Settings::default()
            }),
        }
    }

    async fn save_settings(&self, settings: &Settings) -> Result<(), StoreError> {
        let data = serde_json::to_string(settings)
            .map_err(|_| StoreError("the settings can't be saved".to_string()))?;
        sqlx::query("REPLACE INTO settings (builder_id, data) VALUES (?, ?)")
            .bind(self.builder_id)
            .bind(data)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

impl SqliteStore {
    /// Adds the projects of a CSV file: all of them or, if a name is used meanwhile, none.
    /// One with an id exists already and only gets the new unit types.
    pub async fn import_projects(&self, projects: &[Project]) -> Result<bool, StoreError> {
        let mut tx = self.begin().await?;
        for project in projects {
            if project.id == 0 {
                let id = write_project(&mut tx, self.builder_id, None, "", None, project).await?;
                if id.is_none() {
                    return Ok(false);
                }
                continue;
            }
            for unit in &project.units {
                self.own_project(&mut tx, project.id).await?;
                write_unit(&mut tx, self.builder_id, project.id, None, unit).await?;
            }
        }
        tx.commit().await?;
        Ok(true)
    }

    /// Fails if this is not one of the builder's own projects, for example a CRM copy.
    async fn own_project(&self, tx: &mut SqliteConnection, id: u32) -> Result<(), StoreError> {
        let own: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM projects WHERE id = ? AND builder_id = ? AND source = '')",
        )
        .bind(id)
        .bind(self.builder_id)
        .fetch_one(tx)
        .await?;
        match own {
            true => Ok(()),
            false => Err(StoreError("that project can't be changed here".to_string())),
        }
    }
}

impl ProjectStore for SqliteStore {
    async fn projects_are_read_only(&self) -> Result<bool, StoreError> {
        Ok(self.connection().await?.connected)
    }

    async fn save_project(
        &self,
        id: Option<u32>,
        project: &Project,
    ) -> Result<Option<u32>, StoreError> {
        let mut tx = self.begin().await?;
        let saved = write_project(&mut tx, self.builder_id, id, "", None, project).await?;
        tx.commit().await?;
        Ok(saved)
    }

    async fn save_unit(&self, project_id: u32, unit: &Unit) -> Result<u32, StoreError> {
        let mut tx = self.begin().await?;
        self.own_project(&mut tx, project_id).await?;
        let id = write_unit(&mut tx, self.builder_id, project_id, None, unit).await?;
        tx.commit().await?;
        Ok(id)
    }

    async fn save_field(&self, id: Option<u32>, field: &CustomField) -> Result<bool, StoreError> {
        let saved = match id {
            Some(id) => {
                sqlx::query(
                    "UPDATE custom_fields SET name = ?, searchable = ?, active = ?
                     WHERE id = ? AND builder_id = ?",
                )
                .bind(&field.name)
                .bind(field.searchable)
                .bind(field.active)
                .bind(id)
                .bind(self.builder_id)
                .execute(&self.pool)
                .await
            }
            None => {
                sqlx::query(
                    "INSERT INTO custom_fields (builder_id, name, searchable, kind)
                     VALUES (?, ?, ?, ?)",
                )
                .bind(self.builder_id)
                .bind(&field.name)
                .bind(field.searchable)
                .bind(field.kind.key())
                .execute(&self.pool)
                .await
            }
        };
        Ok(unless_duplicate(saved)?.is_some())
    }
}

impl SessionStore for SqliteStore {
    async fn lead_for_session(&self, token_hash: &str) -> Result<Option<u32>, StoreError> {
        let id = sqlx::query_scalar(
            "SELECT lead_id FROM web_sessions WHERE token_hash = ? AND builder_id = ?",
        )
        .bind(token_hash)
        .bind(self.builder_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(id)
    }

    async fn start_session(
        &self,
        token_hash: &str,
        now: NaiveDateTime,
        chat: bool,
    ) -> Result<Option<u32>, StoreError> {
        // The count and the new lead are in one writing transaction. So two visitors at
        // the same moment can't both be the last one within the limit.
        let mut tx = self.begin().await?;
        if chat && !self.usage_in(&mut tx, now).await?.has_room() {
            return Ok(None);
        }

        // The number makes visitors easy to tell apart in alerts and the dashboard.
        let lead_id: u32 = sqlx::query_scalar(
            "INSERT INTO leads (builder_id, name, created_at, chat_started_at)
             SELECT ?1, 'Web visitor ' || (COUNT(*) + 1), ?2, CASE WHEN ?3 THEN ?2 END
             FROM leads WHERE builder_id = ?1
             RETURNING id",
        )
        .bind(self.builder_id)
        .bind(now)
        .bind(chat)
        .fetch_one(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO web_sessions (token_hash, builder_id, lead_id, created_at)
             VALUES (?, ?, ?, ?)",
        )
        .bind(token_hash)
        .bind(self.builder_id)
        .bind(lead_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(Some(lead_id))
    }

    async fn may_chat(
        &self,
        lead_id: u32,
        now: NaiveDateTime,
        start: bool,
    ) -> Result<bool, StoreError> {
        let mut tx = self.begin().await?;
        let started: Option<NaiveDateTime> =
            sqlx::query_scalar("SELECT chat_started_at FROM leads WHERE id = ? AND builder_id = ?")
                .bind(lead_id)
                .bind(self.builder_id)
                .fetch_one(&mut *tx)
                .await?;
        if self.usage_in(&mut tx, now).await?.has_room() {
            if start && started.is_none() {
                // A buyer who only used the contact form until now.
                sqlx::query("UPDATE leads SET chat_started_at = ? WHERE id = ? AND builder_id = ?")
                    .bind(now)
                    .bind(lead_id)
                    .bind(self.builder_id)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
            }
            return Ok(true);
        }

        // At the limit, only a chat that is still going on may be finished.
        let last: Option<NaiveDateTime> = sqlx::query_scalar(
            "SELECT MAX(sent_at) FROM messages WHERE lead_id = ? AND builder_id = ?",
        )
        .bind(lead_id)
        .bind(self.builder_id)
        .fetch_one(&mut *tx)
        .await?;
        let open_until = |at: NaiveDateTime| at + TimeDelta::hours(OPEN_CHAT_HOURS);
        Ok(started.is_some_and(|at| open_until(last.unwrap_or(at)) > now))
    }
}

/// Helpers for tests in any file.
#[cfg(test)]
pub mod testing {
    use super::*;
    use crate::store::FIRST_BUILDER_ID;
    use tempfile::TempDir;

    /// A temporary folder for one test's database. It is deleted when dropped.
    pub fn temp_dir() -> TempDir {
        tempfile::tempdir().unwrap()
    }

    pub async fn database_in(dir: &TempDir) -> Database {
        let url = format!("sqlite://{}", dir.path().join("test.db").display());
        Database::open(&url).await.unwrap()
    }

    /// Opens the database in `dir` for Demo Homes, without the second fake builder.
    /// Calling it again is like restarting the app.
    pub async fn open_in(dir: &TempDir) -> SqliteStore {
        let store = database_in(dir).await.builder(FIRST_BUILDER_ID);
        store.seed_demo_homes().await.unwrap();
        store
    }

    impl SqliteStore {
        /// The whole database again, for tests with several builders.
        pub fn database(&self) -> Database {
            Database::of(self.pool.clone())
        }

        /// The project with this full name, whatever its status.
        pub async fn find_project(&self, name: &str) -> Result<Option<Project>, StoreError> {
            let mut projects = self.load_projects().await?.into_iter();
            Ok(projects.find(|project| crate::projects::same(&project.name, name)))
        }

        pub fn pool(&self) -> &SqlitePool {
            &self.pool
        }

        pub async fn run_sql(&self, sql: &'static str) {
            sqlx::query(sql).execute(&self.pool).await.unwrap();
        }

        pub async fn count(&self, sql: &'static str) -> i64 {
            sqlx::query_scalar(sql).fetch_one(&self.pool).await.unwrap()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{open_in, temp_dir};
    use super::*;
    use crate::projects::{LAKH, Search};

    fn visit(time: &str) -> Visit {
        Visit {
            project_name: "Demo Green Heights".to_string(),
            project_id: 1,
            unit: "2 BHK Flat".to_string(),
            unit_id: 1,
            state: VisitState::Requested,
            status: Availability::Available,
            date: "2026-12-23".parse().unwrap(),
            time: time.parse().unwrap(),
            list: PropertyList::Current,
        }
    }

    fn alert() -> NewAlert {
        NewAlert {
            reason: "visit_booked".to_string(),
            summary: "A visit".to_string(),
            created_at: "2026-12-22T14:30:00".parse().unwrap(),
        }
    }

    /// Proposes the visit and books it at once. The rules in between are in tools.rs.
    async fn book(store: &SqliteStore) -> Result<Booking, StoreError> {
        let visit = visit("16:30:00");
        store.propose_visit(1, &visit, alert().created_at).await?;
        store.book_visit(1, &visit, &alert()).await
    }

    async fn search(area: &str, bhk: u8, max_price_lakh: u64) -> Vec<String> {
        let dir = temp_dir();
        let store = open_in(&dir).await;
        let search = Search {
            kind: None,
            area: area.to_string(),
            bhk: Some(bhk),
            max_price: max_price_lakh * LAKH,
            features: vec![],
        };
        let found = search.matches(&store.all_projects().await.unwrap());
        found.into_iter().map(|p| p.name).collect()
    }

    #[tokio::test]
    async fn search_finds_a_match_at_exactly_the_budget() {
        assert_eq!(search("Baner", 2, 85).await, ["Demo Green Heights"]);
    }

    #[tokio::test]
    async fn search_returns_nothing_when_no_project_matches() {
        assert!(search("Wakad", 3, 500).await.is_empty());
    }

    #[tokio::test]
    async fn search_ignores_letter_case_in_area() {
        assert_eq!(search("bAnEr", 2, 100).await, ["Demo Green Heights"]);
    }

    #[tokio::test]
    async fn search_excludes_projects_over_budget() {
        assert!(search("Baner", 2, 84).await.is_empty());
    }

    #[tokio::test]
    async fn seeding_twice_adds_nothing_and_keeps_changes() {
        let dir = temp_dir();
        let store = open_in(&dir).await; // seeds once
        store
            .run_sql("UPDATE units SET price_from = 8000000 WHERE id = 1")
            .await;

        store.seed_demo_homes().await.unwrap();

        assert_eq!(store.count("SELECT COUNT(*) FROM projects").await, 10);
        assert_eq!(store.count("SELECT COUNT(*) FROM leads").await, 1);
        assert_eq!(search_price(&store).await, 80 * LAKH);
    }

    async fn search_price(store: &SqliteStore) -> u64 {
        let project = store.find_project("demo green heights").await.unwrap();
        project.unwrap().units[0].price_from
    }

    #[tokio::test]
    async fn a_renamed_property_does_not_come_back_after_a_restart() {
        let dir = temp_dir();
        let store = open_in(&dir).await;
        let mut project = store
            .find_project("Demo Orchard Villa")
            .await
            .unwrap()
            .unwrap();
        project.name = "Demo Mango Villa".to_string();
        assert_eq!(
            store.save_project(Some(project.id), &project).await,
            Ok(Some(project.id))
        );

        let store = open_in(&dir).await; // seeds again

        let saved = store.find_project("Demo Mango Villa").await.unwrap();
        assert_eq!(saved, Some(project)); // features included
        let old = store.find_project("Demo Orchard Villa").await.unwrap();
        assert_eq!(old, None);
        assert_eq!(store.count("SELECT COUNT(*) FROM projects").await, 10);
    }

    #[tokio::test]
    async fn two_properties_or_fields_cannot_have_the_same_name() {
        let dir = temp_dir();
        let store = open_in(&dir).await;
        let mut villa = store
            .find_project("Demo Orchard Villa")
            .await
            .unwrap()
            .unwrap();
        villa.name = "Demo Lake View".to_string();
        assert_eq!(store.save_project(Some(villa.id), &villa).await, Ok(None));
        assert_eq!(store.save_project(None, &villa).await, Ok(None));

        let field = CustomField {
            id: 0,
            name: "GARDEN".to_string(),
            kind: FieldKind::Text,
            searchable: true,
            active: true,
        };
        assert_eq!(store.save_field(None, &field).await, Ok(false));
    }

    #[tokio::test]
    async fn a_property_that_is_not_available_is_never_found_proposed_or_booked() {
        for hide in ["unit", "sold out", "project"] {
            let dir = temp_dir();
            let store = open_in(&dir).await;
            let now = alert().created_at;
            let pending = visit("16:30:00");
            store.propose_visit(1, &pending, now).await.unwrap();

            let mut project = store
                .find_project("Demo Green Heights")
                .await
                .unwrap()
                .unwrap();
            match hide {
                "unit" => project.units[0].status = Availability::Hidden,
                "sold out" => project.units[0].units_left = Some(0),
                _ => project.active = false,
            }
            store.save_unit(1, &project.units[0]).await.unwrap();
            store.save_project(Some(1), &project).await.unwrap();

            // The database itself refuses, even if a check in tools.rs was too early.
            assert!(store.book_visit(1, &pending, &alert()).await.is_err());
            assert!(store.propose_visit(1, &pending, now).await.is_err());
            assert_eq!(store.count("SELECT COUNT(*) FROM site_visits").await, 0);
            assert_eq!(store.count("SELECT COUNT(*) FROM alerts").await, 0);

            let search = Search {
                kind: None,
                area: "Baner".to_string(),
                bhk: Some(2),
                max_price: 90 * LAKH,
                features: vec![],
            };
            assert_eq!(search.matches(&store.all_projects().await.unwrap()), []);
        }
    }

    #[tokio::test]
    async fn a_switched_off_feature_keeps_its_values() {
        let dir = temp_dir();
        let store = open_in(&dir).await;
        let villa = || async {
            let found = store.find_project("Demo Orchard Villa").await;
            found.unwrap().unwrap()
        };
        let before = villa().await;
        let mut garden = before.units[0]
            .features
            .iter()
            .find(|f| f.field.name == "Garden");
        let mut garden = garden.take().unwrap().field.clone();

        garden.active = false;
        store.save_field(Some(garden.id), &garden).await.unwrap();
        let mut off = villa().await;
        assert_eq!(
            off.units[0].features.len(),
            before.units[0].features.len() - 1
        );
        // Saving the property meanwhile must not lose the value.
        off.units[0].price_from = 280 * LAKH;
        store.save_unit(off.id, &off.units[0]).await.unwrap();

        garden.active = true;
        store.save_field(Some(garden.id), &garden).await.unwrap();
        let after = villa().await;
        assert_eq!(after.units[0].features, before.units[0].features);
        assert_eq!(after.units[0].price_from, 280 * LAKH);
    }

    #[tokio::test]
    async fn settings_are_saved_and_start_with_the_defaults() {
        let dir = temp_dir();
        let store = open_in(&dir).await;
        assert_eq!(store.settings().await, Ok(Settings::default()));

        let settings = Settings {
            agent_name: "Tara".to_string(),
            holidays: vec!["2026-12-25".parse().unwrap()],
            ..Settings::default()
        };
        store.save_settings(&settings).await.unwrap();

        assert_eq!(open_in(&dir).await.settings().await, Ok(settings));
    }

    #[tokio::test]
    async fn the_database_refuses_the_same_visit_twice() {
        let dir = temp_dir();
        let store = open_in(&dir).await;

        let first = book(&store).await;
        let second = book(&store).await;

        assert_eq!(
            (first, second),
            (Ok(Booking::Booked), Ok(Booking::AlreadyBooked))
        );
        assert_eq!(store.count("SELECT COUNT(*) FROM site_visits").await, 1);
        assert_eq!(store.count("SELECT COUNT(*) FROM alerts").await, 1);
    }

    #[tokio::test]
    async fn only_the_exact_pending_visit_can_be_booked() {
        let dir = temp_dir();
        let store = open_in(&dir).await;
        let now = alert().created_at;
        let four = visit("16:00:00");
        let five = visit("17:00:00");

        assert!(store.book_visit(1, &four, &alert()).await.is_err());
        store.propose_visit(1, &four, now).await.unwrap();
        store.propose_visit(1, &five, now).await.unwrap(); // replaces the first

        assert!(store.book_visit(1, &four, &alert()).await.is_err());
        assert_eq!(store.count("SELECT COUNT(*) FROM site_visits").await, 0);
        assert_eq!(
            store.book_visit(1, &five, &alert()).await,
            Ok(Booking::Booked)
        );
        assert_eq!(store.lead(1).await.unwrap().unwrap().pending, None);
    }

    #[tokio::test]
    async fn an_alert_is_marked_done_once() {
        let dir = temp_dir();
        let store = open_in(&dir).await;
        let now = alert().created_at;
        store.add_alert(1, &alert()).await.unwrap();

        assert_eq!(store.mark_alert_done(1, now).await, Ok(true));
        assert_eq!(store.mark_alert_done(1, now).await, Ok(false));
        assert_eq!(store.mark_alert_done(99, now).await, Ok(false));
        let lead = store.lead(1).await.unwrap().unwrap();
        assert_eq!(lead.alerts[0].done_at, Some(now));
    }

    #[tokio::test]
    async fn if_the_alert_cannot_be_saved_the_visit_is_not_saved_either() {
        let dir = temp_dir();
        let store = open_in(&dir).await;
        store.run_sql("DROP TABLE alerts").await;

        let result = book(&store).await;

        assert!(result.is_err());
        assert_eq!(store.count("SELECT COUNT(*) FROM site_visits").await, 0);
    }

    #[tokio::test]
    async fn everything_is_still_there_after_a_restart() {
        let dir = temp_dir();
        let wants = Requirements {
            kind: Some(Kind::Flat),
            area: Some("Baner".to_string()),
            bhk: Some(2),
            budget: None,
        };
        let store = open_in(&dir).await;
        store.save_requirements(1, &wants).await.unwrap();
        book(&store).await.unwrap();
        drop(store);

        let lead = open_in(&dir).await.lead(1).await.unwrap().unwrap();

        assert_eq!(lead.name, "Test Buyer");
        assert_eq!(lead.requirements, wants);
        let expected = Visit {
            state: VisitState::Booked,
            ..visit("16:30:00")
        };
        assert_eq!(lead.visits, [expected]);
        assert_eq!(lead.alerts.len(), 1);
        assert_eq!(lead.alerts[0].summary, alert().summary);
        assert_eq!(lead.alerts[0].done_at, None);
    }

    #[tokio::test]
    async fn each_session_gets_its_own_new_lead() {
        let dir = temp_dir();
        let store = open_in(&dir).await;
        let now = alert().created_at;

        let first = store.start_session("hash-1", now, true).await.unwrap();
        let second = store.start_session("hash-2", now, true).await.unwrap();

        assert_eq!((first, second), (Some(2), Some(3))); // 1 is the terminal chat's lead
        assert_eq!(store.lead_for_session("hash-1").await, Ok(Some(2)));
        assert_eq!(store.lead_for_session("hash-2").await, Ok(Some(3)));
        assert_eq!(store.lead_for_session("unknown").await, Ok(None));
        let lead = store.lead(2).await.unwrap().unwrap();
        assert_eq!(lead.name, "Web visitor 2");
    }

    #[tokio::test]
    async fn a_session_that_cannot_be_saved_leaves_no_lead_behind() {
        let dir = temp_dir();
        let store = open_in(&dir).await;
        let now = alert().created_at;
        store.start_session("same", now, true).await.unwrap();

        assert!(store.start_session("same", now, true).await.is_err());

        assert_eq!(store.count("SELECT COUNT(*) FROM leads").await, 2);
    }

    #[tokio::test]
    async fn a_wrong_database_url_is_a_clear_error() {
        let error = Database::open("mysql://localhost/x").await.err();
        assert!(error.unwrap().0.contains("DATABASE_URL must look like"));
    }
}
