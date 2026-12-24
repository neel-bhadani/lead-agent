//! The whole database, before a builder is chosen: builders, logins and AI usage.
//!
//! This is the only file with queries across builders. For the platform admin it only
//! counts things. It never reads a buyer's name, phone or messages.

use std::str::FromStr;

use chrono::NaiveDateTime;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode};
use sqlx::{FromRow, SqliteConnection, SqlitePool};

use super::{SqliteStore, unless_duplicate};
use crate::llm::{Spent, Tokens};
use crate::settings::Settings;
use crate::store::{FIRST_BUILDER_ID, StoreError};
use crate::users::Role;

const DEMO_VILLAS: &str = "demo-villas";

#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct Builder {
    pub id: u32,
    pub name: String,
    /// The chat link is /c/slug.
    pub slug: String,
    pub active: bool,
    pub monthly_leads: u32,
    pub monthly_ai_calls: u32,
}

/// What a builder used in the current month.
#[derive(Debug, Clone, PartialEq, FromRow, serde::Serialize)]
pub struct Usage {
    /// Chats that new buyers started.
    pub leads: u32,
    pub monthly_leads: u32,
    pub ai_calls: u32,
    pub monthly_ai_calls: u32,
}

impl Usage {
    /// If a new buyer may still start a chat.
    pub fn has_room(&self) -> bool {
        self.leads < self.monthly_leads && self.ai_calls < self.monthly_ai_calls
    }

    /// One text for each limit that is at 80% or more.
    pub fn warnings(&self) -> Vec<String> {
        [
            ("new chats", self.leads, self.monthly_leads),
            ("AI requests", self.ai_calls, self.monthly_ai_calls),
        ]
        .into_iter()
        .filter(|(_, used, limit)| u64::from(*used) * 100 >= u64::from(*limit) * 80)
        .map(|(what, used, limit)| {
            if used >= limit {
                format!("The monthly limit of {limit} {what} is reached.")
            } else {
                let percent = u64::from(used) * 100 / u64::from(limit);
                format!("{percent}% of this month's {limit} {what} are used.")
            }
        })
        .collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: u32,
    /// None only for a platform admin.
    pub builder_id: Option<u32>,
    pub role: Role,
    pub name: String,
    pub email: String,
    pub must_change: bool,
    pub active: bool,
    /// False for sales staff who only have chosen projects, see `access_of`.
    pub all_projects: bool,
}

impl User {
    pub fn is_owner(&self) -> bool {
        self.role == Role::Owner
    }
}

#[derive(FromRow)]
pub(super) struct UserRow {
    id: u32,
    builder_id: Option<u32>,
    role: String,
    name: String,
    email: String,
    password_hash: String,
    must_change: bool,
    active: bool,
    all_projects: bool,
}

pub(super) fn to_user(row: UserRow) -> Result<User, StoreError> {
    let role = Role::from_key(&row.role)
        .ok_or_else(|| StoreError("a user has an unknown role".to_string()))?;
    Ok(User {
        id: row.id,
        builder_id: row.builder_id,
        role,
        name: row.name,
        email: row.email,
        must_change: row.must_change,
        active: row.active,
        all_projects: row.all_projects,
    })
}

/// The limits of a new builder. The platform admin can change them for each builder.
const DEFAULT_MONTHLY_LEADS: u32 = 200;
const DEFAULT_MONTHLY_AI_CALLS: u32 = 5000;

/// A user to add. The password is already hashed.
pub struct NewUser {
    pub name: String,
    pub email: String,
    pub password_hash: String,
}

/// Cheap to clone: every clone shares the same database connections.
#[derive(Clone)]
pub struct Database {
    pool: SqlitePool,
}

impl Database {
    /// Opens the database, creating the file if needed, and runs new migrations.
    pub async fn open(url: &str) -> Result<Self, StoreError> {
        // sqlx would treat something like mysql://... as a file name, so check first.
        if !url.starts_with("sqlite:") {
            let message = "DATABASE_URL must look like sqlite://lead-agent.db";
            return Err(StoreError(message.to_string()));
        }
        let options = SqliteConnectOptions::from_str(url)?
            .create_if_missing(true)
            // One builder's long read then doesn't stop another builder's writes.
            .journal_mode(SqliteJournalMode::Wal);
        let pool = SqlitePool::connect_with(options).await?;
        sqlx::migrate!().run(&pool).await?;

        Ok(Self { pool })
    }

    #[cfg(test)]
    pub fn of(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// The only way to get to a builder's data.
    pub fn builder(&self, builder_id: u32) -> SqliteStore {
        SqliteStore {
            pool: self.pool.clone(),
            builder_id,
        }
    }

    /// Adds the two fake builders. Safe to run again.
    pub async fn seed(&self) -> Result<(), StoreError> {
        // This also keeps lead 1 for the terminal chat, so no web visitor can get it.
        self.builder(FIRST_BUILDER_ID).seed_demo_homes().await?;
        self.add_builder("Demo Villas", DEMO_VILLAS).await?; // None if it exists
        if let Some(villas) = self.builder_by_slug(DEMO_VILLAS).await? {
            self.builder(villas.id).seed_demo_villas().await?;
        }
        Ok(())
    }

    // Builders

    /// None if the chat link is already used.
    pub async fn add_builder(&self, name: &str, slug: &str) -> Result<Option<u32>, StoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let added = sqlx::query_scalar(
            "INSERT INTO builders (name, slug, monthly_leads, monthly_ai_calls)
                 VALUES (?, ?, ?, ?) RETURNING id",
        )
        .bind(name)
        .bind(slug)
        .bind(DEFAULT_MONTHLY_LEADS)
        .bind(DEFAULT_MONTHLY_AI_CALLS)
        .fetch_one(&mut *tx)
        .await;
        let Some(id) = unless_duplicate::<u32>(added)? else {
            return Ok(None);
        };
        let settings = Settings {
            builder_name: name.to_string(),
            ..Settings::default()
        };
        let settings = serde_json::to_string(&settings)
            .map_err(|_| StoreError("the settings can't be saved".to_string()))?;
        sqlx::query("INSERT INTO settings (builder_id, data) VALUES (?, ?)")
            .bind(id)
            .bind(settings)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO crm_connection (builder_id) VALUES (?)")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(id))
    }

    /// A quick check for /health.
    pub async fn can_be_read(&self) -> Result<(), StoreError> {
        sqlx::query("SELECT id FROM builders LIMIT 1")
            .fetch_optional(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn builders(&self) -> Result<Vec<Builder>, StoreError> {
        Ok(sqlx::query_as("SELECT * FROM builders ORDER BY id")
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn builder_by_id(&self, id: u32) -> Result<Option<Builder>, StoreError> {
        Ok(sqlx::query_as("SELECT * FROM builders WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn builder_by_slug(&self, slug: &str) -> Result<Option<Builder>, StoreError> {
        Ok(sqlx::query_as("SELECT * FROM builders WHERE slug = ?")
            .bind(slug)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn switch_builder(&self, id: u32, active: bool) -> Result<(), StoreError> {
        sqlx::query("UPDATE builders SET active = ? WHERE id = ?")
            .bind(active)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn save_limits(&self, id: u32, leads: u32, ai_calls: u32) -> Result<(), StoreError> {
        sqlx::query("UPDATE builders SET monthly_leads = ?, monthly_ai_calls = ? WHERE id = ?")
            .bind(leads)
            .bind(ai_calls)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// How many leads and booked visits a builder has in total.
    pub async fn totals(&self, builder_id: u32) -> Result<(u32, u32), StoreError> {
        Ok(sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM leads WHERE builder_id = ?1),
                 (SELECT COUNT(*) FROM site_visits WHERE builder_id = ?1 AND state = 'booked')",
        )
        .bind(builder_id)
        .fetch_one(&self.pool)
        .await?)
    }

    // Logins

    pub async fn has_admin(&self) -> Result<bool, StoreError> {
        Ok(
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users WHERE role = 'admin')")
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// Adds a platform admin, or gives an existing one a new password. Returns false if
    /// the email address belongs to somebody at a builder.
    pub async fn save_admin(&self, admin: &NewUser) -> Result<bool, StoreError> {
        let id: Option<u32> = sqlx::query_scalar(
            "INSERT INTO users (role, name, email, password_hash) VALUES ('admin', ?, ?, ?)
             ON CONFLICT (email) DO UPDATE SET password_hash = excluded.password_hash,
                 must_change = 0, active = 1
                 WHERE users.role = 'admin'
             RETURNING id",
        )
        .bind(&admin.name)
        .bind(&admin.email)
        .bind(&admin.password_hash)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(id) = id {
            self.end_sessions_of(id).await?;
        }
        Ok(id.is_some())
    }

    /// The user with this email address and the hash of their password.
    pub async fn user_by_email(&self, email: &str) -> Result<Option<(User, String)>, StoreError> {
        let row: Option<UserRow> = sqlx::query_as("SELECT * FROM users WHERE email = ?")
            .bind(email)
            .fetch_optional(&self.pool)
            .await?;
        row.map(|row| {
            let hash = row.password_hash.clone();
            Ok((to_user(row)?, hash))
        })
        .transpose()
    }

    /// Saves a password that the user chose, and logs them out everywhere.
    pub async fn change_password(&self, user_id: u32, hash: &str) -> Result<(), StoreError> {
        sqlx::query("UPDATE users SET password_hash = ?, must_change = 0 WHERE id = ?")
            .bind(hash)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        self.end_sessions_of(user_id).await
    }

    pub async fn start_login(
        &self,
        token_hash: &str,
        user_id: u32,
        now: NaiveDateTime,
        ends_at: NaiveDateTime,
    ) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM login_sessions WHERE ends_at <= ?")
            .bind(now)
            .execute(&self.pool)
            .await?;
        sqlx::query("INSERT INTO login_sessions (token_hash, user_id, ends_at) VALUES (?, ?, ?)")
            .bind(token_hash)
            .bind(user_id)
            .bind(ends_at)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Who is logged in. Read for every page, so switching a user off works at once.
    pub async fn logged_in(
        &self,
        token_hash: &str,
        now: NaiveDateTime,
    ) -> Result<Option<User>, StoreError> {
        let row: Option<UserRow> = sqlx::query_as(
            "SELECT u.* FROM login_sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = ? AND s.ends_at > ? AND u.active",
        )
        .bind(token_hash)
        .bind(now)
        .fetch_optional(&self.pool)
        .await?;
        row.map(to_user).transpose()
    }

    pub async fn end_login(&self, token_hash: &str) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM login_sessions WHERE token_hash = ?")
            .bind(token_hash)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn end_sessions_of(&self, user_id: u32) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM login_sessions WHERE user_id = ?")
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

/// The builder's own usage.
impl SqliteStore {
    pub async fn usage(&self, now: NaiveDateTime) -> Result<Usage, StoreError> {
        let mut connection = self.pool.acquire().await?;
        self.usage_in(&mut connection, now).await
    }

    pub(super) async fn usage_in(
        &self,
        connection: &mut SqliteConnection,
        now: NaiveDateTime,
    ) -> Result<Usage, StoreError> {
        // Dates are saved as 2026-12-22..., so they can be compared as text.
        Ok(sqlx::query_as(
            "SELECT b.monthly_leads, b.monthly_ai_calls,
                 (SELECT COUNT(*) FROM leads WHERE builder_id = b.id
                     AND chat_started_at >= ?2 || '-01') AS leads,
                 COALESCE((SELECT calls FROM ai_usage
                     WHERE builder_id = b.id AND month = ?2), 0) AS ai_calls
             FROM builders b WHERE b.id = ?1",
        )
        .bind(self.builder_id)
        .bind(month(now))
        .fetch_one(connection)
        .await?)
    }

    pub async fn count_ai_call(&self, now: NaiveDateTime) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO ai_usage (builder_id, month, calls) VALUES (?, ?, 1)
             ON CONFLICT (builder_id, month) DO UPDATE SET calls = calls + 1",
        )
        .bind(self.builder_id)
        .bind(month(now))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Adds what one reply used to this month.
    pub async fn count_ai_tokens(
        &self,
        now: NaiveDateTime,
        spent: &Spent,
    ) -> Result<(), StoreError> {
        let tokens = spent.tokens;
        sqlx::query(
            "INSERT INTO ai_tokens
                 (builder_id, month, model, input, cache_write, cache_read, output)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (builder_id, month, model) DO UPDATE SET
                 input = input + excluded.input,
                 cache_write = cache_write + excluded.cache_write,
                 cache_read = cache_read + excluded.cache_read,
                 output = output + excluded.output",
        )
        .bind(self.builder_id)
        .bind(month(now))
        .bind(&spent.model)
        .bind(tokens.input as i64)
        .bind(tokens.cache_write as i64)
        .bind(tokens.cache_read as i64)
        .bind(tokens.output as i64)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// This month's tokens, one entry for each model.
    pub async fn ai_tokens(&self, now: NaiveDateTime) -> Result<Vec<Spent>, StoreError> {
        let rows: Vec<(String, i64, i64, i64, i64)> = sqlx::query_as(
            "SELECT model, input, cache_write, cache_read, output FROM ai_tokens
             WHERE builder_id = ? AND month = ? ORDER BY model",
        )
        .bind(self.builder_id)
        .bind(month(now))
        .fetch_all(&self.pool)
        .await?;
        let spent = rows
            .into_iter()
            .map(|(model, input, cache_write, cache_read, output)| Spent {
                model,
                tokens: Tokens {
                    input: input as u64,
                    cache_write: cache_write as u64,
                    cache_read: cache_read as u64,
                    output: output as u64,
                },
            });
        Ok(spent.collect())
    }
}

pub fn month(now: NaiveDateTime) -> String {
    now.format("%Y-%m").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warnings_start_at_80_percent() {
        let usage = |leads, ai_calls| Usage {
            leads,
            monthly_leads: 10,
            ai_calls,
            monthly_ai_calls: 1000,
        };
        assert!(usage(7, 799).warnings().is_empty());
        assert_eq!(
            usage(8, 800).warnings(),
            [
                "80% of this month's 10 new chats are used.",
                "80% of this month's 1000 AI requests are used."
            ]
        );
        assert!(usage(9, 999).has_room());
        assert!(!usage(10, 0).has_room() && !usage(0, 1000).has_room());
        assert!(usage(10, 0).warnings()[0].contains("is reached"));
    }
}
