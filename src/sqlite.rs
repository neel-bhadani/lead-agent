//! The SQLite version of `LeadStore`. All SQL lives here and in `migrations/`.

use std::collections::HashMap;
use std::str::FromStr;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{FromRow, SqlitePool};

use crate::projects::{Project, fake_projects};
use crate::store::{
    Alert, ChatMessage, Contact, FAKE_LEAD_ID, Lead, LeadStore, NewAlert, NewMessage, PendingVisit,
    Requirements, Sender, SessionStore, StoreError, Visit,
};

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
    bhk: Option<u8>,
    max_price_lakh: Option<u32>,
    created_at: Option<NaiveDateTime>,
    last_message_at: Option<NaiveDateTime>,
}

#[derive(FromRow)]
struct AlertRow {
    id: u32,
    lead_id: u32,
    reason: String,
    summary: String,
    created_at: NaiveDateTime,
    done_at: Option<NaiveDateTime>,
}

#[derive(FromRow)]
struct PendingRow {
    lead_id: u32,
    name: String,
    visit_date: NaiveDate,
    visit_time: NaiveTime,
    proposed_at: NaiveDateTime,
    shown: bool,
    answered: bool,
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

/// Name, area, type, BHK and price.
type ProjectRow = (String, String, String, u8, u32);

fn to_project((name, area, kind, bhk, price_lakh): ProjectRow) -> Project {
    Project {
        name,
        area,
        kind,
        bhk,
        price_lakh,
    }
}

/// Cheap to clone: every clone shares the same database connections.
#[derive(Clone)]
pub struct SqliteStore {
    pool: SqlitePool,
}

impl SqliteStore {
    /// Opens the database, creating the file if needed, and runs new migrations.
    pub async fn open(url: &str) -> Result<Self, StoreError> {
        // sqlx would treat something like mysql://... as a file name, so check first.
        if !url.starts_with("sqlite:") {
            let message = "DATABASE_URL must look like sqlite://lead-agent.db";
            return Err(StoreError(message.to_string()));
        }
        let options = SqliteConnectOptions::from_str(url)?.create_if_missing(true);
        let pool = SqlitePool::connect_with(options).await?;
        sqlx::migrate!().run(&pool).await?;

        Ok(Self { pool })
    }

    /// Adds the fake lead and projects. Safe to run again: existing rows are left alone.
    pub async fn seed(&self) -> Result<(), StoreError> {
        sqlx::query("INSERT INTO leads (id, name) VALUES (?, ?) ON CONFLICT (id) DO NOTHING")
            .bind(FAKE_LEAD_ID)
            .bind("Test Buyer")
            .execute(&self.pool)
            .await?;

        for project in fake_projects() {
            sqlx::query(
                "INSERT INTO projects (name, area, kind, bhk, price_lakh) VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT (name) DO NOTHING",
            )
            .bind(project.name)
            .bind(project.area)
            .bind(project.kind)
            .bind(project.bhk)
            .bind(project.price_lakh)
            .execute(&self.pool)
            .await?;
        }

        Ok(())
    }
}

impl SqliteStore {
    /// Loads one lead, or all of them if `lead_id` is None, oldest first.
    async fn load_leads(&self, lead_id: Option<u32>) -> Result<Vec<Lead>, StoreError> {
        let rows: Vec<LeadRow> = sqlx::query_as(
            "SELECT id, name, contact_name, phone, area, bhk, max_price_lakh, created_at,
                 (SELECT MAX(sent_at) FROM messages WHERE lead_id = leads.id) AS last_message_at
             FROM leads WHERE ?1 IS NULL OR id = ?1 ORDER BY id",
        )
        .bind(lead_id)
        .fetch_all(&self.pool)
        .await?;

        let visits: Vec<(u32, String, NaiveDate, NaiveTime)> = sqlx::query_as(
            "SELECT v.lead_id, p.name, v.visit_date, v.visit_time
             FROM site_visits v JOIN projects p ON p.id = v.project_id
             WHERE ?1 IS NULL OR v.lead_id = ?1 ORDER BY v.visit_date, v.visit_time",
        )
        .bind(lead_id)
        .fetch_all(&self.pool)
        .await?;

        let alerts: Vec<AlertRow> = sqlx::query_as(
            "SELECT id, lead_id, reason, summary, created_at, done_at FROM alerts
             WHERE ?1 IS NULL OR lead_id = ?1 ORDER BY id",
        )
        .bind(lead_id)
        .fetch_all(&self.pool)
        .await?;

        // shown: the AI replied after the proposal.
        // answered: the buyer wrote again after the first such reply.
        let pending: Vec<PendingRow> = sqlx::query_as(
            "SELECT w.lead_id, p.name, w.visit_date, w.visit_time, w.proposed_at,
                 EXISTS (SELECT 1 FROM messages ai WHERE ai.lead_id = w.lead_id
                     AND ai.sender = 'ai' AND ai.id > w.last_message_id) AS shown,
                 EXISTS (SELECT 1 FROM messages buyer WHERE buyer.lead_id = w.lead_id
                     AND buyer.sender = 'buyer' AND buyer.id > (
                         SELECT MIN(ai.id) FROM messages ai WHERE ai.lead_id = w.lead_id
                         AND ai.sender = 'ai' AND ai.id > w.last_message_id)) AS answered
             FROM pending_visits w JOIN projects p ON p.id = w.project_id
             WHERE ?1 IS NULL OR w.lead_id = ?1",
        )
        .bind(lead_id)
        .fetch_all(&self.pool)
        .await?;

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
                    area: row.area,
                    bhk: row.bhk,
                    max_price_lakh: row.max_price_lakh,
                },
                visits: vec![],
                pending: None,
                alerts: vec![],
                created_at: row.created_at,
                last_message_at: row.last_message_at,
            })
            .collect();

        // Put each row with its own lead, like groupBy('lead_id') in Laravel.
        let positions: HashMap<u32, usize> =
            leads.iter().enumerate().map(|(i, l)| (l.id, i)).collect();
        for (lead_id, project_name, date, time) in visits {
            if let Some(&i) = positions.get(&lead_id) {
                leads[i].visits.push(Visit {
                    project_name,
                    date,
                    time,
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
                });
            }
        }
        for row in pending {
            if let Some(&i) = positions.get(&row.lead_id) {
                leads[i].pending = Some(PendingVisit {
                    visit: Visit {
                        project_name: row.name,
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
        sqlx::query("UPDATE leads SET contact_name = ?, phone = ? WHERE id = ?")
            .bind(&contact.name)
            .bind(&contact.phone)
            .bind(lead_id)
            .execute(&self.pool)
            .await?;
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
                 (lead_id, project_id, visit_date, visit_time, proposed_at, last_message_id)
             SELECT ?1, id, ?2, ?3, ?4,
                 (SELECT COALESCE(MAX(id), 0) FROM messages WHERE lead_id = ?1)
             FROM projects WHERE name = ?5",
        )
        .bind(lead_id)
        .bind(visit.date)
        .bind(visit.time)
        .bind(now)
        .bind(&visit.project_name)
        .execute(&self.pool)
        .await?;
        if saved.rows_affected() == 0 {
            return Err(StoreError("that project does not exist".to_string()));
        }
        Ok(())
    }

    async fn save_requirements(
        &self,
        lead_id: u32,
        wants: &Requirements,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE leads SET area = ?, bhk = ?, max_price_lakh = ? WHERE id = ?")
            .bind(&wants.area)
            .bind(wants.bhk)
            .bind(wants.max_price_lakh)
            .bind(lead_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn search_projects(
        &self,
        area: &str,
        bhk: u8,
        max_price_lakh: u32,
    ) -> Result<Vec<Project>, StoreError> {
        let rows: Vec<ProjectRow> = sqlx::query_as(
            "SELECT name, area, kind, bhk, price_lakh FROM projects
             WHERE LOWER(area) = LOWER(?) AND bhk = ? AND price_lakh <= ?
             ORDER BY price_lakh, name",
        )
        .bind(area)
        .bind(bhk)
        .bind(max_price_lakh)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(to_project).collect())
    }

    async fn find_project(&self, name: &str) -> Result<Option<Project>, StoreError> {
        let row: Option<ProjectRow> = sqlx::query_as(
            "SELECT name, area, kind, bhk, price_lakh FROM projects WHERE LOWER(name) = LOWER(?)",
        )
        .bind(name)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(to_project))
    }

    async fn book_visit(
        &self,
        lead_id: u32,
        visit: &Visit,
        alert: &NewAlert,
    ) -> Result<bool, StoreError> {
        // If we return before commit(), sqlx undoes everything done with `tx`.
        let mut tx = self.pool.begin().await?;

        let pending = sqlx::query(
            "DELETE FROM pending_visits
             WHERE lead_id = ? AND visit_date = ? AND visit_time = ?
             AND project_id = (SELECT id FROM projects WHERE name = ?)",
        )
        .bind(lead_id)
        .bind(visit.date)
        .bind(visit.time)
        .bind(&visit.project_name)
        .execute(&mut *tx)
        .await?;
        if pending.rows_affected() == 0 {
            return Err(StoreError("that visit is not pending".to_string()));
        }

        let result = sqlx::query(
            "INSERT INTO site_visits (lead_id, project_id, visit_date, visit_time)
             SELECT ?, id, ?, ? FROM projects WHERE name = ?",
        )
        .bind(lead_id)
        .bind(visit.date)
        .bind(visit.time)
        .bind(&visit.project_name)
        .execute(&mut *tx)
        .await;

        let inserted = match result {
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => return Ok(false),
            other => other?,
        };
        if inserted.rows_affected() == 0 {
            return Err(StoreError("that project does not exist".to_string()));
        }

        sqlx::query(
            "INSERT INTO alerts (lead_id, visit_id, reason, summary, created_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(lead_id)
        .bind(inserted.last_insert_rowid())
        .bind(&alert.reason)
        .bind(&alert.summary)
        .bind(alert.created_at)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(true)
    }

    async fn add_alert(&self, lead_id: u32, alert: &NewAlert) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO alerts (lead_id, reason, summary, created_at) VALUES (?, ?, ?, ?)",
        )
        .bind(lead_id)
        .bind(&alert.reason)
        .bind(&alert.summary)
        .bind(alert.created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn mark_alert_done(&self, alert_id: u32, now: NaiveDateTime) -> Result<bool, StoreError> {
        let updated = sqlx::query("UPDATE alerts SET done_at = ? WHERE id = ? AND done_at IS NULL")
            .bind(now)
            .bind(alert_id)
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
            "INSERT INTO messages (lead_id, sender, body, sent_at, client_id, reply_to, cards)
             VALUES (?, ?, ?, ?, ?, ?, ?) RETURNING id",
        )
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
        let message: Option<MessageRow> =
            sqlx::query_as("SELECT * FROM messages WHERE lead_id = ? AND client_id = ?")
                .bind(lead_id)
                .bind(client_id)
                .fetch_optional(&self.pool)
                .await?;
        let Some(message) = message.map(to_message) else {
            return Ok(None);
        };
        let reply: Option<MessageRow> =
            sqlx::query_as("SELECT * FROM messages WHERE lead_id = ? AND reply_to = ?")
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
        let rows: Vec<MessageRow> =
            sqlx::query_as("SELECT * FROM messages WHERE lead_id = ? ORDER BY id DESC LIMIT ?")
                .bind(lead_id)
                .bind(limit)
                .fetch_all(&self.pool)
                .await?;

        // The query returns the newest first, so turn the list around.
        Ok(rows.into_iter().rev().map(to_message).collect())
    }
}

impl SessionStore for SqliteStore {
    async fn lead_for_session(&self, token_hash: &str) -> Result<Option<u32>, StoreError> {
        let id = sqlx::query_scalar("SELECT lead_id FROM web_sessions WHERE token_hash = ?")
            .bind(token_hash)
            .fetch_optional(&self.pool)
            .await?;
        Ok(id)
    }

    async fn start_session(&self, token_hash: &str, now: NaiveDateTime) -> Result<u32, StoreError> {
        let mut tx = self.pool.begin().await?;

        // The number makes visitors easy to tell apart in alerts and the dashboard.
        let lead_id: u32 = sqlx::query_scalar(
            "INSERT INTO leads (name, created_at)
             SELECT 'Web visitor ' || (COALESCE(MAX(id), 0) + 1), ? FROM leads
             RETURNING id",
        )
        .bind(now)
        .fetch_one(&mut *tx)
        .await?;

        sqlx::query("INSERT INTO web_sessions (token_hash, lead_id, created_at) VALUES (?, ?, ?)")
            .bind(token_hash)
            .bind(lead_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(lead_id)
    }
}

/// Helpers for tests in any file.
#[cfg(test)]
pub mod testing {
    use super::*;
    use tempfile::TempDir;

    /// A temporary folder for one test's database. It is deleted when dropped.
    pub fn temp_dir() -> TempDir {
        tempfile::tempdir().unwrap()
    }

    /// Opens the database in `dir`. Calling it again is like restarting the app.
    pub async fn open_in(dir: &TempDir) -> SqliteStore {
        let url = format!("sqlite://{}", dir.path().join("test.db").display());
        let store = SqliteStore::open(&url).await.unwrap();
        store.seed().await.unwrap();
        store
    }

    impl SqliteStore {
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

    fn visit(time: &str) -> Visit {
        Visit {
            project_name: "Demo Green Heights".to_string(),
            date: "2026-12-23".parse().unwrap(),
            time: time.parse().unwrap(),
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
    async fn book(store: &SqliteStore) -> Result<bool, StoreError> {
        let visit = visit("16:30:00");
        store.propose_visit(1, &visit, alert().created_at).await?;
        store.book_visit(1, &visit, &alert()).await
    }

    async fn search(area: &str, bhk: u8, max_price_lakh: u32) -> Vec<String> {
        let dir = temp_dir();
        let store = open_in(&dir).await;
        let found = store.search_projects(area, bhk, max_price_lakh).await;
        found.unwrap().into_iter().map(|p| p.name).collect()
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
            .run_sql("UPDATE projects SET price_lakh = 80 WHERE name = 'Demo Green Heights'")
            .await;

        store.seed().await.unwrap();

        assert_eq!(store.count("SELECT COUNT(*) FROM projects").await, 4);
        assert_eq!(store.count("SELECT COUNT(*) FROM leads").await, 1);
        assert_eq!(search_price(&store).await, 80);
    }

    async fn search_price(store: &SqliteStore) -> u32 {
        store.search_projects("Baner", 2, 100).await.unwrap()[0].price_lakh
    }

    #[tokio::test]
    async fn the_database_refuses_the_same_visit_twice() {
        let dir = temp_dir();
        let store = open_in(&dir).await;

        let first = book(&store).await;
        let second = book(&store).await;

        assert_eq!((first, second), (Ok(true), Ok(false)));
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
        assert_eq!(store.book_visit(1, &five, &alert()).await, Ok(true));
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
            area: Some("Baner".to_string()),
            bhk: Some(2),
            max_price_lakh: None,
        };
        let store = open_in(&dir).await;
        store.save_requirements(1, &wants).await.unwrap();
        book(&store).await.unwrap();
        drop(store);

        let lead = open_in(&dir).await.lead(1).await.unwrap().unwrap();

        assert_eq!(lead.name, "Test Buyer");
        assert_eq!(lead.requirements, wants);
        assert_eq!(lead.visits, [visit("16:30:00")]);
        assert_eq!(lead.alerts.len(), 1);
        assert_eq!(lead.alerts[0].summary, alert().summary);
        assert_eq!(lead.alerts[0].done_at, None);
    }

    #[tokio::test]
    async fn each_session_gets_its_own_new_lead() {
        let dir = temp_dir();
        let store = open_in(&dir).await;
        let now = alert().created_at;

        let first = store.start_session("hash-1", now).await.unwrap();
        let second = store.start_session("hash-2", now).await.unwrap();

        assert_eq!((first, second), (2, 3)); // 1 is the terminal chat's lead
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
        store.start_session("same", now).await.unwrap();

        assert!(store.start_session("same", now).await.is_err());

        assert_eq!(store.count("SELECT COUNT(*) FROM leads").await, 2);
    }

    #[tokio::test]
    async fn a_wrong_database_url_is_a_clear_error() {
        let error = SqliteStore::open("mysql://localhost/x").await.err();
        assert!(error.unwrap().0.contains("DATABASE_URL must look like"));
    }
}
