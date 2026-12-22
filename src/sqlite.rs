//! The SQLite version of `LeadStore`. All SQL lives here and in `migrations/`.

use std::str::FromStr;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;

use crate::projects::{Project, fake_projects};
use crate::store::{
    Alert, ChatMessage, FAKE_LEAD_ID, Lead, LeadStore, Requirements, Sender, StoreError, Visit,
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

/// Name, area, BHK and budget.
type LeadRow = (String, Option<String>, Option<u8>, Option<u32>);
type ProjectRow = (String, String, u8, u32);

fn to_project((name, area, bhk, price_lakh): ProjectRow) -> Project {
    Project {
        name,
        area,
        bhk,
        price_lakh,
    }
}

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
                "INSERT INTO projects (name, area, bhk, price_lakh) VALUES (?, ?, ?, ?)
                 ON CONFLICT (name) DO NOTHING",
            )
            .bind(project.name)
            .bind(project.area)
            .bind(project.bhk)
            .bind(project.price_lakh)
            .execute(&self.pool)
            .await?;
        }

        Ok(())
    }
}

impl LeadStore for SqliteStore {
    async fn lead(&self, lead_id: u32) -> Result<Option<Lead>, StoreError> {
        let row: Option<LeadRow> =
            sqlx::query_as("SELECT name, area, bhk, max_price_lakh FROM leads WHERE id = ?")
                .bind(lead_id)
                .fetch_optional(&self.pool)
                .await?;
        let Some((name, area, bhk, max_price_lakh)) = row else {
            return Ok(None);
        };

        let visits: Vec<(String, NaiveDate, NaiveTime)> = sqlx::query_as(
            "SELECT p.name, v.visit_date, v.visit_time
             FROM site_visits v JOIN projects p ON p.id = v.project_id
             WHERE v.lead_id = ? ORDER BY v.visit_date, v.visit_time",
        )
        .bind(lead_id)
        .fetch_all(&self.pool)
        .await?;

        let alerts: Vec<(String, String, NaiveDateTime)> = sqlx::query_as(
            "SELECT reason, summary, created_at FROM alerts WHERE lead_id = ? ORDER BY id",
        )
        .bind(lead_id)
        .fetch_all(&self.pool)
        .await?;

        Ok(Some(Lead {
            id: lead_id,
            name,
            requirements: Requirements {
                area,
                bhk,
                max_price_lakh,
            },
            visits: visits
                .into_iter()
                .map(|(project_name, date, time)| Visit {
                    project_name,
                    date,
                    time,
                })
                .collect(),
            alerts: alerts
                .into_iter()
                .map(|(reason, summary, created_at)| Alert {
                    reason,
                    summary,
                    created_at,
                })
                .collect(),
        }))
    }

    async fn all_leads(&self) -> Result<Vec<Lead>, StoreError> {
        let ids: Vec<u32> = sqlx::query_scalar("SELECT id FROM leads ORDER BY id")
            .fetch_all(&self.pool)
            .await?;

        let mut leads = Vec::new();
        for id in ids {
            leads.extend(self.lead(id).await?);
        }
        Ok(leads)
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
            "SELECT name, area, bhk, price_lakh FROM projects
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
            "SELECT name, area, bhk, price_lakh FROM projects WHERE LOWER(name) = LOWER(?)",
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
        alert: &Alert,
    ) -> Result<bool, StoreError> {
        // If we return before commit(), sqlx undoes everything done with `tx`.
        let mut tx = self.pool.begin().await?;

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

    async fn add_alert(&self, lead_id: u32, alert: &Alert) -> Result<(), StoreError> {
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

    async fn add_message(&self, lead_id: u32, message: &ChatMessage) -> Result<(), StoreError> {
        let sender = match message.sender {
            Sender::Buyer => "buyer",
            Sender::Ai => "ai",
        };
        sqlx::query("INSERT INTO messages (lead_id, sender, body, sent_at) VALUES (?, ?, ?, ?)")
            .bind(lead_id)
            .bind(sender)
            .bind(&message.text)
            .bind(message.sent_at)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn recent_messages(
        &self,
        lead_id: u32,
        limit: u32,
    ) -> Result<Vec<ChatMessage>, StoreError> {
        let rows: Vec<(String, String, NaiveDateTime)> = sqlx::query_as(
            "SELECT sender, body, sent_at FROM messages WHERE lead_id = ? ORDER BY id DESC LIMIT ?",
        )
        .bind(lead_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        // The query returns the newest first, so turn the list around.
        Ok(rows
            .into_iter()
            .rev()
            .map(|(sender, text, sent_at)| ChatMessage {
                sender: if sender == "ai" {
                    Sender::Ai
                } else {
                    Sender::Buyer
                },
                text,
                sent_at,
            })
            .collect())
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

    fn alert() -> Alert {
        Alert {
            reason: "visit_booked".to_string(),
            summary: "A visit".to_string(),
            created_at: "2026-12-22T14:30:00".parse().unwrap(),
        }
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

        let first = store.book_visit(1, &visit("16:30:00"), &alert()).await;
        let second = store.book_visit(1, &visit("16:30:00"), &alert()).await;

        assert_eq!((first, second), (Ok(true), Ok(false)));
        assert_eq!(store.count("SELECT COUNT(*) FROM site_visits").await, 1);
        assert_eq!(store.count("SELECT COUNT(*) FROM alerts").await, 1);
    }

    #[tokio::test]
    async fn if_the_alert_cannot_be_saved_the_visit_is_not_saved_either() {
        let dir = temp_dir();
        let store = open_in(&dir).await;
        store.run_sql("DROP TABLE alerts").await;

        let result = store.book_visit(1, &visit("16:30:00"), &alert()).await;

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
        store
            .book_visit(1, &visit("16:30:00"), &alert())
            .await
            .unwrap();
        drop(store);

        let lead = open_in(&dir).await.lead(1).await.unwrap().unwrap();

        assert_eq!(lead.name, "Test Buyer");
        assert_eq!(lead.requirements, wants);
        assert_eq!(lead.visits, [visit("16:30:00")]);
        assert_eq!(lead.alerts, [alert()]);
    }

    #[tokio::test]
    async fn a_wrong_database_url_is_a_clear_error() {
        let error = SqliteStore::open("mysql://localhost/x").await.err();
        assert!(error.unwrap().0.contains("DATABASE_URL must look like"));
    }
}
