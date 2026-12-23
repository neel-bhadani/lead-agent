//! Fake projects, and fake campaigns with leads, visits and sales, to show the dashboard.
//! Every row is marked as demo data and can be removed again.

use chrono::{NaiveDateTime, NaiveTime, TimeDelta};

use super::{SqliteStore, write_project};
use crate::campaigns::Source;
use crate::projects::{Project, demo_projects, same};
use crate::store::{FIRST_BUILDER_ID, LeadStore, StoreError};
use crate::token::short_code;

/// The only builders that can get demo data.
pub const DEMO_BUILDERS: [&str; 2] = ["demo-homes", "demo-villas"];

struct Plan {
    name: &'static str,
    source: Source,
    started_days_ago: i64,
    /// Days from the start.
    lasts: Option<i64>,
    active: bool,
    spend: u64,
    /// How many leads, and how many of them (always the first ones) have a phone
    /// number, a visit and a sale.
    leads: [i64; 4],
}

const PLANS: [Plan; 3] = [
    Plan {
        name: "Demo: Facebook home buyers",
        source: Source::Facebook,
        started_days_ago: 20,
        lasts: Some(40),
        active: true,
        spend: 30_000,
        leads: [8, 6, 3, 1],
    },
    Plan {
        name: "Demo: Google search",
        source: Source::Google,
        started_days_ago: 15,
        lasts: None,
        active: true,
        spend: 18_000,
        leads: [5, 4, 2, 1],
    },
    Plan {
        name: "Demo: Highway hoarding",
        source: Source::Hoarding,
        started_days_ago: 45,
        lasts: Some(30),
        active: false,
        spend: 60_000,
        leads: [2, 1, 0, 0],
    },
];

impl SqliteStore {
    /// Returns false if the demo data is already there; then nothing changes. The rows
    /// are written directly, so none of them goes to a CRM.
    pub async fn add_demo_data(&self, now: NaiveDateTime) -> Result<bool, StoreError> {
        let new_projects = self.add_demo_projects().await?;
        Ok(self.add_demo_campaigns(now).await? || new_projects)
    }

    /// The projects go into the builder's own list, which Connected mode doesn't use.
    async fn add_demo_projects(&self) -> Result<bool, StoreError> {
        let mut tx = self.begin().await?;
        let there: Vec<(u32, String, bool)> =
            sqlx::query_as("SELECT id, name, active FROM projects WHERE demo AND builder_id = ?")
                .bind(self.builder_id)
                .fetch_all(&mut *tx)
                .await?;
        let mut changed = false;
        for project in demo_projects(self.builder_id != FIRST_BUILDER_ID) {
            let old = there.iter().find(|(_, name, _)| same(name, &project.name));
            match old {
                Some((.., true)) => {}
                // It was hidden and not deleted, because a real buyer had to do with it.
                Some((id, ..)) => {
                    sqlx::query("UPDATE projects SET active = 1 WHERE id = ? AND builder_id = ?")
                        .bind(id)
                        .bind(self.builder_id)
                        .execute(&mut *tx)
                        .await?;
                    changed = true;
                }
                None => {
                    let added =
                        write_project(&mut tx, self.builder_id, None, "", None, &project).await?;
                    changed |= added.is_some();
                }
            }
        }
        tx.commit().await?;
        Ok(changed)
    }

    async fn add_demo_campaigns(&self, now: NaiveDateTime) -> Result<bool, StoreError> {
        let projects = self.all_projects().await?;
        let projects: Vec<Project> = projects
            .iter()
            .filter_map(Project::only_available)
            .collect();
        if projects.is_empty() {
            let message = "demo data needs at least one project with an available unit type";
            return Err(StoreError(message.to_string()));
        }
        // All or nothing.
        let mut tx = self.begin().await?;
        let there: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM campaigns WHERE demo AND builder_id = ?)",
        )
        .bind(self.builder_id)
        .fetch_one(&mut *tx)
        .await?;
        if there {
            return Ok(false);
        }
        let mut number = 0;
        for (i, plan) in PLANS.iter().enumerate() {
            let started = now - TimeDelta::days(plan.started_days_ago);
            let ends_on = plan
                .lasts
                .map(|days| started.date() + TimeDelta::days(days));
            // The first campaign has a project, so its link shows a card.
            let campaign: u32 = sqlx::query_scalar(
                "INSERT INTO campaigns (builder_id, code, name, source, starts_on, ends_on,
                     project_id, active, spend_rupees, demo)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1) RETURNING id",
            )
            .bind(self.builder_id)
            .bind(short_code())
            .bind(plan.name)
            .bind(plan.source.name())
            .bind(started.date())
            .bind(ends_on)
            .bind((i == 0).then(|| projects[0].id))
            .bind(plan.active)
            .bind(plan.spend as i64)
            .fetch_one(&mut *tx)
            .await?;

            let [leads, phones, visits, sales] = plan.leads;
            for n in 0..leads {
                number += 1;
                let project = &projects[number as usize % projects.len()];
                let unit = &project.units[number as usize % project.units.len()];
                let came = started + TimeDelta::days(n + 1);
                let lead: u32 = sqlx::query_scalar(
                    "INSERT INTO leads (builder_id, name, contact_name, phone, property_type,
                         area, bhk, budget_rupees, created_at, demo)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1) RETURNING id",
                )
                .bind(self.builder_id)
                .bind(format!("Demo visitor {number}"))
                .bind((n < phones).then(|| format!("Demo Buyer {number}")))
                .bind((n < phones).then(|| format!("+9198000001{number:02}")))
                .bind(unit.kind.name())
                .bind(&project.area)
                .bind(unit.bhk)
                .bind(unit.price_from as i64)
                .bind(came)
                .fetch_one(&mut *tx)
                .await?;
                sqlx::query(
                    "INSERT INTO lead_campaigns
                         (builder_id, lead_id, first_id, latest_id, latest_at)
                     VALUES (?1, ?2, ?3, ?3, ?4)",
                )
                .bind(self.builder_id)
                .bind(lead)
                .bind(campaign)
                .bind(came)
                .execute(&mut *tx)
                .await?;
                sqlx::query(
                    "INSERT INTO messages (builder_id, lead_id, sender, body, sent_at)
                     VALUES (?1, ?2, 'buyer', 'Demo data: a fake message.', ?3),
                         (?1, ?2, 'ai', 'Demo data: a fake reply.', ?3)",
                )
                .bind(self.builder_id)
                .bind(lead)
                .bind(came)
                .execute(&mut *tx)
                .await?;
                if n < visits {
                    sqlx::query(
                        "INSERT INTO site_visits
                             (builder_id, lead_id, project_id, unit_id, visit_date, visit_time)
                         VALUES (?, ?, ?, ?, ?, ?)",
                    )
                    .bind(self.builder_id)
                    .bind(lead)
                    .bind(project.id)
                    .bind(unit.id)
                    .bind(came.date() + TimeDelta::days(2))
                    .bind(NaiveTime::from_hms_opt(11, 0, 0))
                    .execute(&mut *tx)
                    .await?;
                }
                if n < sales {
                    let sold = came + TimeDelta::days(5);
                    sqlx::query(
                        "INSERT INTO sales (builder_id, lead_id, project_id, unit_id, sold_on,
                             price_rupees, created_at)
                         VALUES (?, ?, ?, ?, ?, ?, ?)",
                    )
                    .bind(self.builder_id)
                    .bind(lead)
                    .bind(project.id)
                    .bind(unit.id)
                    .bind(sold.date())
                    .bind(unit.price_from as i64)
                    .bind(sold)
                    .execute(&mut *tx)
                    .await?;
                }
            }
        }
        tx.commit().await?;
        Ok(true)
    }

    /// Removes exactly the rows marked as demo data and what hangs on them. A real lead
    /// that came through a demo link stays and becomes Direct. A demo project that a real
    /// lead, campaign or user has to do with is only hidden. Returns false if there was
    /// nothing to remove.
    pub async fn remove_demo_data(&self) -> Result<bool, StoreError> {
        let mut tx = self.begin().await?;
        // Everything that points to a lead goes first.
        for sql in [
            "DELETE FROM sales WHERE builder_id = ?1
             AND lead_id IN (SELECT id FROM leads WHERE demo AND builder_id = ?1)",
            "DELETE FROM alerts WHERE builder_id = ?1
             AND lead_id IN (SELECT id FROM leads WHERE demo AND builder_id = ?1)",
            "DELETE FROM site_visits WHERE builder_id = ?1
             AND lead_id IN (SELECT id FROM leads WHERE demo AND builder_id = ?1)",
            "DELETE FROM messages WHERE builder_id = ?1
             AND lead_id IN (SELECT id FROM leads WHERE demo AND builder_id = ?1)",
            "DELETE FROM lead_projects WHERE builder_id = ?1
             AND lead_id IN (SELECT id FROM leads WHERE demo AND builder_id = ?1)",
            "DELETE FROM lead_campaigns WHERE builder_id = ?1
             AND lead_id IN (SELECT id FROM leads WHERE demo AND builder_id = ?1)",
            "UPDATE lead_campaigns SET first_id = NULL WHERE builder_id = ?1
             AND first_id IN (SELECT id FROM campaigns WHERE demo AND builder_id = ?1)",
            "UPDATE lead_campaigns SET latest_id = NULL WHERE builder_id = ?1
             AND latest_id IN (SELECT id FROM campaigns WHERE demo AND builder_id = ?1)",
        ] {
            sqlx::query(sql)
                .bind(self.builder_id)
                .execute(&mut *tx)
                .await?;
        }
        let leads = sqlx::query("DELETE FROM leads WHERE demo AND builder_id = ?")
            .bind(self.builder_id)
            .execute(&mut *tx)
            .await?;
        let campaigns = sqlx::query("DELETE FROM campaigns WHERE demo AND builder_id = ?")
            .bind(self.builder_id)
            .execute(&mut *tx)
            .await?;
        let mut projects = 0;
        for sql in [
            "UPDATE projects SET active = 0 WHERE demo AND active AND builder_id = ?1",
            "DELETE FROM unit_fields WHERE builder_id = ?1 AND unit_id IN (
                 SELECT u.id FROM units u JOIN unused_demo p ON p.id = u.project_id
                 WHERE p.builder_id = ?1)",
            "DELETE FROM units WHERE builder_id = ?1
             AND project_id IN (SELECT id FROM unused_demo WHERE builder_id = ?1)",
            "DELETE FROM projects WHERE builder_id = ?1
             AND id IN (SELECT id FROM unused_demo WHERE builder_id = ?1)",
        ] {
            let changed = sqlx::query(sql)
                .bind(self.builder_id)
                .execute(&mut *tx)
                .await?;
            projects += changed.rows_affected();
        }
        tx.commit().await?;
        Ok(leads.rows_affected() + campaigns.rows_affected() + projects > 0)
    }
}
