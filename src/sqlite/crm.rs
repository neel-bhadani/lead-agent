//! The SQL for Connected mode: the connection, copies of the CRM's properties, and the
//! queue of changes that still have to reach the CRM.

use std::collections::BTreeSet;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use sqlx::{FromRow, SqliteConnection};

use super::{SqliteStore, write_project};
use crate::crm::{Change, Connection, Job, Mapping, QueueItem};
use crate::projects::Project;
use crate::store::{LeadStore, NewAlert, StoreError, Visit, VisitState};
use crate::token;
use crate::tools::{VISIT_BOOKED, VISIT_REFUSED, VISIT_REQUESTED};

/// Adding changes to the queue. All of these do nothing in Built-in mode.
impl SqliteStore {
    /// `tx` is the transaction that saves the change itself, so one is never saved
    /// without the other.
    async fn queue(
        &self,
        tx: &mut SqliteConnection,
        kind: &str,
        lead_id: u32,
        item_id: i64,
    ) -> Result<(), StoreError> {
        // A row that nobody has read yet will be sent with the newest data anyway.
        sqlx::query(
            "INSERT INTO crm_queue (builder_id, source, kind, lead_id, item_id, request_id)
             SELECT c.builder_id, c.source, ?1, ?2, ?3, ?4 FROM crm_connection c
             WHERE c.builder_id = ?5 AND c.source <> '' AND NOT EXISTS (
                 SELECT 1 FROM crm_queue q WHERE q.builder_id = ?5 AND q.source = c.source
                 AND q.kind = ?1 AND q.item_id = ?3 AND q.state = 'waiting' AND q.taken = 0)",
        )
        .bind(kind)
        .bind(lead_id)
        .bind(item_id)
        .bind(token::new_token())
        .bind(self.builder_id)
        .execute(tx)
        .await?;
        Ok(())
    }

    pub(super) async fn queue_lead(
        &self,
        tx: &mut SqliteConnection,
        lead_id: u32,
    ) -> Result<(), StoreError> {
        self.queue(tx, "lead", lead_id, lead_id.into()).await
    }

    pub(super) async fn queue_visit(
        &self,
        tx: &mut SqliteConnection,
        lead_id: u32,
        visit_id: u32,
    ) -> Result<(), StoreError> {
        self.queue_new_lead(tx, lead_id).await?;
        self.queue(tx, "visit", lead_id, visit_id.into()).await
    }

    pub(super) async fn queue_alert(
        &self,
        tx: &mut SqliteConnection,
        lead_id: u32,
        alert_id: i64,
    ) -> Result<(), StoreError> {
        self.queue_new_lead(tx, lead_id).await?;
        self.queue(tx, "alert", lead_id, alert_id).await
    }

    /// The CRM must know a lead before it can get its visits and alerts.
    async fn queue_new_lead(
        &self,
        tx: &mut SqliteConnection,
        lead_id: u32,
    ) -> Result<(), StoreError> {
        let known: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM crm_leads l
                 JOIN crm_connection c ON c.source = l.source AND c.builder_id = l.builder_id
                 WHERE l.lead_id = ?1 AND l.builder_id = ?2)
             OR EXISTS (SELECT 1 FROM crm_queue q
                 JOIN crm_connection c ON c.source = q.source AND c.builder_id = q.builder_id
                 WHERE q.lead_id = ?1 AND q.builder_id = ?2
                 AND q.kind = 'lead' AND q.state IN ('waiting', 'failed'))",
        )
        .bind(lead_id)
        .bind(self.builder_id)
        .fetch_one(&mut *tx)
        .await?;
        if known {
            return Ok(());
        }
        self.queue_lead(tx, lead_id).await
    }

    /// Saves the CRM's answer about a visit, and opens its alert again with the new
    /// reason, so the team tells the buyer.
    async fn finish_visit(
        &self,
        tx: &mut SqliteConnection,
        visit_id: u32,
        state: VisitState,
        reason: &str,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE site_visits SET state = ? WHERE id = ? AND builder_id = ?")
            .bind(state.key())
            .bind(visit_id)
            .bind(self.builder_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE alerts SET reason = ?, done_at = NULL WHERE visit_id = ? AND builder_id = ?",
        )
        .bind(reason)
        .bind(visit_id)
        .bind(self.builder_id)
        .execute(&mut *tx)
        .await?;
        Ok(())
    }
}

#[derive(FromRow)]
struct ConnectionRow {
    source: String,
    url: String,
    mapping: String,
    last_sync_at: Option<NaiveDateTime>,
    sync_ok: bool,
    sync_note: String,
}

#[derive(FromRow)]
struct JobRow {
    id: u32,
    kind: String,
    lead_id: u32,
    item_id: u32,
    request_id: String,
    request: Option<String>,
    attempts: u32,
}

#[derive(FromRow)]
struct VisitRow {
    project_id: u32,
    visit_date: NaiveDate,
    visit_time: NaiveTime,
    crm_id: Option<String>,
}

impl SqliteStore {
    pub async fn connection(&self) -> Result<Connection, StoreError> {
        let row: ConnectionRow =
            sqlx::query_as("SELECT * FROM crm_connection WHERE builder_id = ?")
                .bind(self.builder_id)
                .fetch_one(&self.pool)
                .await?;
        let mapping: Mapping = serde_json::from_str(&row.mapping)
            .map_err(|_| StoreError("the saved field mapping can't be read".to_string()))?;
        Ok(Connection {
            connected: !row.source.is_empty(),
            url: row.url,
            mapping,
            last_sync_at: row.last_sync_at,
            sync_ok: row.sync_ok,
            sync_note: row.sync_note,
        })
    }

    /// Saves the mode, address and mapping. Another address is another CRM, so what we
    /// know about the last sync no longer counts.
    pub async fn save_connection(&self, connection: &Connection) -> Result<(), StoreError> {
        let mapping = serde_json::to_string(&connection.mapping)
            .map_err(|_| StoreError("the field mapping can't be saved".to_string()))?;
        sqlx::query(
            "UPDATE crm_connection SET source = ?1, mapping = ?3,
                 last_sync_at = CASE WHEN url = ?2 THEN last_sync_at END,
                 sync_ok = CASE WHEN url = ?2 THEN sync_ok ELSE 1 END,
                 sync_note = CASE WHEN url = ?2 THEN sync_note ELSE '' END,
                 url = ?2
             WHERE builder_id = ?4",
        )
        .bind(connection.source())
        .bind(&connection.url)
        .bind(mapping)
        .bind(self.builder_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The CRM key, still encrypted. None if there is none.
    pub async fn locked_key(&self) -> Result<Option<Vec<u8>>, StoreError> {
        let key = sqlx::query_scalar("SELECT locked_key FROM crm_connection WHERE builder_id = ?")
            .bind(self.builder_id)
            .fetch_one(&self.pool)
            .await?;
        Ok(key)
    }

    /// Replaces the encrypted CRM key, or removes it.
    pub async fn save_locked_key(&self, key: Option<&[u8]>) -> Result<(), StoreError> {
        sqlx::query("UPDATE crm_connection SET locked_key = ? WHERE builder_id = ?")
            .bind(key)
            .bind(self.builder_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Remembers how the last sync went. `at` is None if it failed.
    pub async fn save_sync(
        &self,
        source: &str,
        at: Option<NaiveDateTime>,
        note: &str,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE crm_connection SET last_sync_at = COALESCE(?1, last_sync_at),
                 sync_ok = ?1 IS NOT NULL, sync_note = ?2
             WHERE source = ?3 AND builder_id = ?4",
        )
        .bind(at)
        .bind(note)
        .bind(source)
        .bind(self.builder_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Replaces our copies with the CRM's properties. One that the CRM no longer has
    /// becomes Hidden, because visits may still point to it.
    pub async fn save_copies(
        &self,
        source: &str,
        copies: &[(String, Project)],
    ) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        let current: String =
            sqlx::query_scalar("SELECT source FROM crm_connection WHERE builder_id = ?")
                .bind(self.builder_id)
                .fetch_one(&mut *tx)
                .await?;
        if current != source {
            return Ok(()); // the builder changed the connection meanwhile
        }

        let old: Vec<(u32, String)> =
            sqlx::query_as("SELECT id, crm_id FROM projects WHERE source = ? AND builder_id = ?")
                .bind(source)
                .bind(self.builder_id)
                .fetch_all(&mut *tx)
                .await?;
        for (crm_id, project) in copies {
            let id = old.iter().find(|(_, old)| old == crm_id).map(|(id, _)| *id);
            write_project(&mut tx, self.builder_id, id, source, Some(crm_id), project).await?;
        }
        let copied: BTreeSet<&String> = copies.iter().map(|(crm_id, _)| crm_id).collect();
        for (id, _) in old.iter().filter(|(_, crm_id)| !copied.contains(crm_id)) {
            sqlx::query("UPDATE projects SET status = 'Hidden' WHERE id = ? AND builder_id = ?")
                .bind(id)
                .bind(self.builder_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Updates one copy. None means the CRM no longer has it. Our name is kept, because
    /// a sync may have made it unique.
    pub async fn update_copy(
        &self,
        source: &str,
        project_id: u32,
        project: Option<&Project>,
    ) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        match project {
            Some(project) => {
                let name: String =
                    sqlx::query_scalar("SELECT name FROM projects WHERE id = ? AND builder_id = ?")
                        .bind(project_id)
                        .bind(self.builder_id)
                        .fetch_one(&mut *tx)
                        .await?;
                let project = Project {
                    name,
                    ..project.clone()
                };
                write_project(
                    &mut tx,
                    self.builder_id,
                    Some(project_id),
                    source,
                    None,
                    &project,
                )
                .await?;
            }
            None => {
                sqlx::query("UPDATE projects SET status = 'Hidden' WHERE id = ? AND source = ? AND builder_id = ?")
                    .bind(project_id)
                    .bind(source)
                    .bind(self.builder_id)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// The CRM's id for one of its properties. None for our own ones.
    pub async fn project_crm_id(
        &self,
        source: &str,
        project_id: u32,
    ) -> Result<Option<String>, StoreError> {
        let id: Option<Option<String>> = sqlx::query_scalar(
            "SELECT crm_id FROM projects WHERE id = ? AND source = ? AND builder_id = ?",
        )
        .bind(project_id)
        .bind(source)
        .bind(self.builder_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(id.flatten())
    }

    /// Like `book_visit`, but the visit is only requested until the CRM accepts it.
    /// Returns the visit's id, or None if it was saved before.
    pub async fn request_visit(
        &self,
        lead_id: u32,
        visit: &Visit,
        alert: &NewAlert,
    ) -> Result<Option<u32>, StoreError> {
        let alert = NewAlert {
            reason: VISIT_REQUESTED.to_string(),
            ..alert.clone()
        };
        self.save_visit(lead_id, visit, &alert, VisitState::Requested)
            .await
    }

    pub async fn visit_state(&self, visit_id: u32) -> Result<VisitState, StoreError> {
        let state: String =
            sqlx::query_scalar("SELECT state FROM site_visits WHERE id = ? AND builder_id = ?")
                .bind(visit_id)
                .bind(self.builder_id)
                .fetch_one(&self.pool)
                .await?;
        super::to_state(&state)
    }

    // The queue

    /// Takes the next change that is due, for one lead or for all. The changes of one
    /// lead stay in order: a visit waits until the CRM knows its lead.
    pub async fn take_job(
        &self,
        now: NaiveDateTime,
        lead_id: Option<u32>,
    ) -> Result<Option<Job>, StoreError> {
        // `taken` is set before the data is read below. So a change after this moment
        // gets its own row, and a change before it is in the data.
        let row: Option<JobRow> = sqlx::query_as(
            "UPDATE crm_queue SET taken = 1, attempts = attempts + 1 WHERE id = (
                 SELECT q.id FROM crm_queue q
                 WHERE q.builder_id = ?3 AND q.state = 'waiting'
                 AND q.source = (SELECT source FROM crm_connection WHERE builder_id = ?3)
                 AND (q.next_try_at IS NULL OR q.next_try_at <= ?1)
                 AND (?2 IS NULL OR q.lead_id = ?2)
                 AND NOT EXISTS (
                     SELECT 1 FROM crm_queue e
                     WHERE e.source = q.source AND e.lead_id = q.lead_id AND e.id < q.id
                     AND (e.state = 'waiting' OR (e.state = 'failed' AND e.kind = 'lead'
                         AND NOT EXISTS (SELECT 1 FROM crm_leads l
                             WHERE l.source = q.source AND l.lead_id = q.lead_id))))
                 ORDER BY q.id LIMIT 1)
             RETURNING id, kind, lead_id, item_id, request_id, request, attempts",
        )
        .bind(now)
        .bind(lead_id)
        .bind(self.builder_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else { return Ok(None) };

        let lead_crm_id: Option<String> = sqlx::query_scalar(
            "SELECT l.crm_id FROM crm_leads l JOIN crm_connection c ON c.source = l.source
                 AND c.builder_id = l.builder_id
             WHERE l.lead_id = ? AND l.builder_id = ?",
        )
        .bind(row.lead_id)
        .bind(self.builder_id)
        .fetch_optional(&self.pool)
        .await?;

        let change = match row.kind.as_str() {
            "lead" => {
                let lead = self.lead(row.lead_id).await?;
                let lead = lead.ok_or(StoreError("a queued lead is missing".to_string()))?;
                Change::Lead {
                    lead: Box::new(lead),
                    crm_id: lead_crm_id,
                }
            }
            "visit" => {
                let visit: VisitRow = sqlx::query_as(
                    "SELECT v.project_id, v.visit_date, v.visit_time, p.crm_id
                     FROM site_visits v JOIN projects p ON p.id = v.project_id
                     WHERE v.id = ? AND v.builder_id = ?",
                )
                .bind(row.item_id)
                .bind(self.builder_id)
                .fetch_one(&self.pool)
                .await?;
                Change::Visit {
                    visit_id: row.item_id,
                    project_id: visit.project_id,
                    project_crm_id: visit.crm_id,
                    lead_crm_id,
                    date: visit.visit_date,
                    time: visit.visit_time,
                }
            }
            _ => {
                let (reason, summary): (String, String) = sqlx::query_as(
                    "SELECT reason, summary FROM alerts WHERE id = ? AND builder_id = ?",
                )
                .bind(row.item_id)
                .bind(self.builder_id)
                .fetch_one(&self.pool)
                .await?;
                Change::Alert {
                    lead_crm_id,
                    reason,
                    summary,
                }
            }
        };
        Ok(Some(Job {
            id: row.id,
            lead_id: row.lead_id,
            request_id: row.request_id,
            request: row
                .request
                .and_then(|json| serde_json::from_str(&json).ok()),
            attempts: row.attempts,
            change,
        }))
    }

    /// Keeps the exact request before it is sent, so every retry sends the same.
    pub async fn save_request(&self, job: &Job) -> Result<(), StoreError> {
        let request = serde_json::to_string(&job.request)
            .map_err(|_| StoreError("a request can't be saved".to_string()))?;
        sqlx::query("UPDATE crm_queue SET request = ? WHERE id = ? AND builder_id = ?")
            .bind(request)
            .bind(job.id)
            .bind(self.builder_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The CRM accepted the change. `crm_id` is the id of a new lead.
    pub async fn job_sent(&self, job: &Job, crm_id: Option<&str>) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        sqlx::query(
            "UPDATE crm_queue SET state = 'sent', request = NULL, last_error = NULL
             WHERE id = ? AND builder_id = ?",
        )
        .bind(job.id)
        .bind(self.builder_id)
        .execute(&mut *tx)
        .await?;
        match &job.change {
            Change::Lead { .. } => {
                if let Some(crm_id) = crm_id {
                    sqlx::query(
                        "INSERT INTO crm_leads (builder_id, source, lead_id, crm_id)
                         SELECT builder_id, source, lead_id, ? FROM crm_queue
                         WHERE id = ? AND builder_id = ?
                         ON CONFLICT (source, lead_id) DO UPDATE SET crm_id = excluded.crm_id",
                    )
                    .bind(crm_id)
                    .bind(job.id)
                    .bind(self.builder_id)
                    .execute(&mut *tx)
                    .await?;
                }
                // Each update has all details, so older failed ones don't matter now.
                sqlx::query(
                    "UPDATE crm_queue SET state = 'sent', request = NULL
                     WHERE kind = 'lead' AND state = 'failed' AND lead_id = ?1 AND id < ?2
                     AND builder_id = ?3
                     AND source = (SELECT source FROM crm_queue WHERE id = ?2)",
                )
                .bind(job.lead_id)
                .bind(job.id)
                .bind(self.builder_id)
                .execute(&mut *tx)
                .await?;
            }
            Change::Visit { visit_id, .. } => {
                self.finish_visit(&mut tx, *visit_id, VisitState::Booked, VISIT_BOOKED)
                    .await?;
            }
            Change::Alert { .. } => {}
        }
        tx.commit().await?;
        Ok(())
    }

    /// The change waits for another try, and so does everything else that is due: the
    /// CRM would most likely refuse that too. `start_again` is for a request that surely
    /// changed nothing in the CRM: it is built again with the newest data.
    pub async fn job_postponed(
        &self,
        job: &Job,
        until: NaiveDateTime,
        error: &str,
        start_again: bool,
    ) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        sqlx::query(
            "UPDATE crm_queue SET last_error = ?1, next_try_at = ?2,
                 taken = CASE WHEN ?3 THEN 0 ELSE taken END,
                 request = CASE WHEN ?3 THEN NULL ELSE request END
             WHERE id = ?4 AND builder_id = ?5",
        )
        .bind(error)
        .bind(until)
        .bind(start_again)
        .bind(job.id)
        .bind(self.builder_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE crm_queue SET next_try_at = ?1 WHERE state = 'waiting'
             AND builder_id = ?2
             AND source = (SELECT source FROM crm_connection WHERE builder_id = ?2)
             AND (next_try_at IS NULL OR next_try_at < ?1)",
        )
        .bind(until)
        .bind(self.builder_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The CRM can't use this change. A person has to look at it. `start_again` means
    /// the same as in `job_postponed`; then a later try gets a new id too, because some
    /// CRMs would repeat their old answer.
    pub async fn job_failed(
        &self,
        job: &Job,
        error: &str,
        start_again: bool,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE crm_queue SET state = 'failed', last_error = ?1,
                 taken = CASE WHEN ?2 THEN 0 ELSE taken END,
                 request = CASE WHEN ?2 THEN NULL ELSE request END,
                 request_id = CASE WHEN ?2 THEN ?3 ELSE request_id END
             WHERE id = ?4 AND builder_id = ?5",
        )
        .bind(error)
        .bind(start_again)
        .bind(token::new_token())
        .bind(job.id)
        .bind(self.builder_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The CRM said no to a visit, for example because the property is sold.
    pub async fn visit_refused(&self, job: &Job, visit_id: u32) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        sqlx::query("UPDATE crm_queue SET state = 'refused', request = NULL WHERE id = ? AND builder_id = ?")
            .bind(job.id)
            .bind(self.builder_id)
            .execute(&mut *tx)
            .await?;
        self.finish_visit(&mut tx, visit_id, VisitState::Refused, VISIT_REFUSED)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Makes waiting changes due now, for one lead or for all.
    pub async fn wake_queue(&self, lead_id: Option<u32>) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE crm_queue SET next_try_at = NULL
             WHERE builder_id = ?2 AND state = 'waiting' AND (?1 IS NULL OR lead_id = ?1)",
        )
        .bind(lead_id)
        .bind(self.builder_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Gives failed changes another chance.
    pub async fn retry_failed(&self) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE crm_queue SET state = 'waiting', next_try_at = NULL, attempts = 0
             WHERE builder_id = ?1 AND state = 'failed'
             AND source = (SELECT source FROM crm_connection WHERE builder_id = ?1)",
        )
        .bind(self.builder_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Everything that is not in the CRM yet, also for a CRM that was used before.
    pub async fn queue_items(&self) -> Result<Vec<QueueItem>, StoreError> {
        let items = sqlx::query_as(
            "SELECT q.kind, q.lead_id, q.state = 'failed' AS failed, q.attempts,
                 q.next_try_at, q.last_error, q.source = c.source AS current
             FROM crm_queue q JOIN crm_connection c ON c.builder_id = q.builder_id
             WHERE q.builder_id = ? AND q.state IN ('waiting', 'failed') ORDER BY q.id",
        )
        .bind(self.builder_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(items)
    }
}
