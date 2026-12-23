//! Campaigns, where leads came from, and sales. Like everything on `SqliteStore`,
//! limited to one builder. None of this is in `LeadStore`, so the AI's tools can't
//! reach it: only a person can mark a sale.

use chrono::{NaiveDate, NaiveDateTime};
use sqlx::FromRow;

use super::{SqliteStore, unless_duplicate};
use crate::campaigns::{Campaign, Numbers, Period, Source};
use crate::store::StoreError;

#[derive(FromRow)]
struct CampaignRow {
    id: u32,
    code: String,
    name: String,
    source: String,
    starts_on: NaiveDate,
    ends_on: Option<NaiveDate>,
    project_id: Option<u32>,
    project_name: Option<String>,
    active: bool,
    spend_rupees: Option<i64>,
    demo: bool,
}

/// A sale to save, already checked.
pub struct NewSale {
    pub project_id: u32,
    pub sold_on: NaiveDate,
    pub price: Option<u64>,
}

/// A sale of one lead, also if it was undone.
#[derive(FromRow)]
pub struct Sale {
    pub id: u32,
    pub project_name: String,
    pub sold_on: NaiveDate,
    pub price_rupees: Option<i64>,
    /// None for demo data.
    pub created_by: Option<String>,
    pub created_at: NaiveDateTime,
    pub undone_by: Option<String>,
    pub undone_at: Option<NaiveDateTime>,
}

fn as_rupees(amount: Option<u64>) -> Option<i64> {
    amount.map(|amount| i64::try_from(amount).unwrap_or(i64::MAX))
}

impl SqliteStore {
    /// The newest first.
    pub async fn campaigns(&self) -> Result<Vec<Campaign>, StoreError> {
        let rows: Vec<CampaignRow> = sqlx::query_as(
            "SELECT c.*, p.name AS project_name FROM campaigns c
             LEFT JOIN projects p ON p.id = c.project_id
             WHERE c.builder_id = ? ORDER BY c.id DESC",
        )
        .bind(self.builder_id)
        .fetch_all(&self.pool)
        .await?;
        let campaigns = rows.into_iter().map(|row| {
            Ok(Campaign {
                source: Source::from_name(&row.source)
                    .ok_or_else(|| StoreError("a campaign has an unknown source".to_string()))?,
                id: row.id,
                code: row.code,
                name: row.name,
                starts_on: row.starts_on,
                ends_on: row.ends_on,
                project_id: row.project_id,
                project_name: row.project_name,
                active: row.active,
                spend: row.spend_rupees.map(i64::unsigned_abs),
                demo: row.demo,
            })
        });
        campaigns.collect()
    }

    /// The campaign of a chat link. None if the code is wrong, belongs to another
    /// builder, or the campaign is not running now: for the buyer these are all the same.
    pub async fn running_campaign(
        &self,
        code: &str,
        today: NaiveDate,
    ) -> Result<Option<Campaign>, StoreError> {
        if code.is_empty() {
            return Ok(None);
        }
        let campaigns = self.campaigns().await?;
        let mut campaigns = campaigns.into_iter();
        Ok(campaigns.find(|c| c.code == code && c.is_running(today)))
    }

    /// Adds a campaign with this code and returns its id.
    pub async fn add_campaign(&self, new: &Campaign) -> Result<u32, StoreError> {
        let id = sqlx::query_scalar(
            "INSERT INTO campaigns (builder_id, code, name, source, starts_on, ends_on,
                 project_id, active, spend_rupees, demo)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
        )
        .bind(self.builder_id)
        .bind(&new.code)
        .bind(&new.name)
        .bind(new.source.name())
        .bind(new.starts_on)
        .bind(new.ends_on)
        .bind(new.project_id)
        .bind(new.active)
        .bind(as_rupees(new.spend))
        .bind(new.demo)
        .fetch_one(&self.pool)
        .await?;
        Ok(id)
    }

    /// Everything except the code can change. Returns false if this builder has no such
    /// campaign.
    pub async fn save_campaign(&self, campaign: &Campaign) -> Result<bool, StoreError> {
        let saved = sqlx::query(
            "UPDATE campaigns SET name = ?, source = ?, starts_on = ?, ends_on = ?,
                 project_id = ?, active = ?, spend_rupees = ?
             WHERE id = ? AND builder_id = ?",
        )
        .bind(&campaign.name)
        .bind(campaign.source.name())
        .bind(campaign.starts_on)
        .bind(campaign.ends_on)
        .bind(campaign.project_id)
        .bind(campaign.active)
        .bind(as_rupees(campaign.spend))
        .bind(campaign.id)
        .bind(self.builder_id)
        .execute(&self.pool)
        .await?;
        Ok(saved.rows_affected() > 0)
    }

    /// Remembers that a lead came through a campaign. It only counts as the one that
    /// brought them if they never wrote or left their phone number before.
    pub async fn came_from(
        &self,
        lead_id: u32,
        campaign_id: u32,
        now: NaiveDateTime,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO lead_campaigns (builder_id, lead_id, first_id, latest_id, latest_at)
             SELECT l.builder_id, l.id,
                 CASE WHEN l.phone IS NULL
                     AND NOT EXISTS (SELECT 1 FROM messages WHERE lead_id = l.id)
                 THEN ?3 END, ?3, ?4
             FROM leads l WHERE l.id = ?2 AND l.builder_id = ?1
             ON CONFLICT (lead_id) DO UPDATE SET latest_id = excluded.latest_id,
                 latest_at = excluded.latest_at
                 WHERE lead_campaigns.latest_id IS NOT excluded.latest_id",
        )
        .bind(self.builder_id)
        .bind(lead_id)
        .bind(campaign_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn latest_campaign(&self, lead_id: u32) -> Result<Option<u32>, StoreError> {
        let id: Option<Option<u32>> = sqlx::query_scalar(
            "SELECT latest_id FROM lead_campaigns WHERE lead_id = ? AND builder_id = ?",
        )
        .bind(lead_id)
        .bind(self.builder_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(id.flatten())
    }

    /// Counts the leads who first came in this period, for the campaign that brought
    /// them. None is Direct.
    pub async fn campaign_numbers(
        &self,
        period: Period,
    ) -> Result<Vec<(Option<u32>, Numbers)>, StoreError> {
        #[derive(FromRow)]
        struct Row {
            first_id: Option<u32>,
            #[sqlx(flatten)]
            numbers: Numbers,
        }
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT a.first_id,
                 SUM(EXISTS (SELECT 1 FROM messages m
                     WHERE m.lead_id = l.id AND m.sender = 'buyer')) AS chats,
                 SUM(l.phone IS NOT NULL) AS phones,
                 SUM((SELECT COUNT(*) FROM site_visits v
                     WHERE v.lead_id = l.id AND v.state = 'booked')) AS visits,
                 SUM((SELECT COUNT(*) FROM sales s
                     WHERE s.lead_id = l.id AND s.undone_at IS NULL)) AS sales
             FROM leads l LEFT JOIN lead_campaigns a ON a.lead_id = l.id
             WHERE l.builder_id = ?1
                 AND (?2 IS NULL OR substr(l.created_at, 1, 10) >= ?2)
                 AND (?3 IS NULL OR substr(l.created_at, 1, 10) <= ?3)
             GROUP BY a.first_id",
        )
        .bind(self.builder_id)
        .bind(period.from)
        .bind(period.to)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|r| (r.first_id, r.numbers)).collect())
    }

    // Sales

    /// Every sale of a lead with who did what, the newest first.
    pub async fn sales_of(&self, lead_id: u32) -> Result<Vec<Sale>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT s.id, p.name AS project_name, s.sold_on, s.price_rupees, s.created_at,
                 s.undone_at, a.name AS created_by, b.name AS undone_by
             FROM sales s JOIN projects p ON p.id = s.project_id
             LEFT JOIN users a ON a.id = s.created_by
             LEFT JOIN users b ON b.id = s.undone_by
             WHERE s.lead_id = ? AND s.builder_id = ? ORDER BY s.id DESC",
        )
        .bind(lead_id)
        .bind(self.builder_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Only called for a person who is logged in. Returns false if the lead is already
    /// marked as sold. The property itself is not changed.
    pub async fn mark_sold(
        &self,
        lead_id: u32,
        sale: &NewSale,
        by: u32,
        now: NaiveDateTime,
    ) -> Result<bool, StoreError> {
        let saved = sqlx::query(
            "INSERT INTO sales (builder_id, lead_id, project_id, sold_on, price_rupees,
                 created_by, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(self.builder_id)
        .bind(lead_id)
        .bind(sale.project_id)
        .bind(sale.sold_on)
        .bind(as_rupees(sale.price))
        .bind(by)
        .bind(now)
        .execute(&self.pool)
        .await;
        Ok(unless_duplicate(saved)?.is_some())
    }

    /// The sale stays as a record, but doesn't count any more. Returns false if this lead
    /// has no such sale, or if it was undone before.
    pub async fn undo_sale(
        &self,
        lead_id: u32,
        sale_id: u32,
        by: u32,
        now: NaiveDateTime,
    ) -> Result<bool, StoreError> {
        let undone = sqlx::query(
            "UPDATE sales SET undone_by = ?, undone_at = ?
             WHERE id = ? AND lead_id = ? AND builder_id = ? AND undone_at IS NULL",
        )
        .bind(by)
        .bind(now)
        .bind(sale_id)
        .bind(lead_id)
        .bind(self.builder_id)
        .execute(&self.pool)
        .await?;
        Ok(undone.rows_affected() > 0)
    }
}
