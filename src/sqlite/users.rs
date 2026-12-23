//! The people of one builder. Like everything on `SqliteStore`, limited to that builder.

use std::collections::BTreeSet;

use chrono::NaiveDateTime;

use super::platform::{NewUser, User, UserRow, to_user};
use super::{SqliteStore, unless_duplicate};
use crate::store::StoreError;
use crate::users::{Access, Role};

/// One new starting password that somebody made for a user of this builder.
#[derive(sqlx::FromRow)]
pub struct PasswordReset {
    pub reset_at: NaiveDateTime,
    /// Whose password it was.
    pub email: String,
    pub by_email: String,
    pub by_admin: bool,
}

impl SqliteStore {
    pub async fn users(&self) -> Result<Vec<User>, StoreError> {
        let rows: Vec<UserRow> =
            sqlx::query_as("SELECT * FROM users WHERE builder_id = ? ORDER BY role, id")
                .bind(self.builder_id)
                .fetch_all(&self.pool)
                .await?;
        rows.into_iter().map(to_user).collect()
    }

    /// The user must choose a new password at the first login. Returns false if the
    /// email address is already used. A platform admin can't be added here: the database
    /// refuses an admin with a builder.
    pub async fn add_user(&self, role: Role, user: &NewUser) -> Result<bool, StoreError> {
        let added = sqlx::query(
            "INSERT INTO users (builder_id, role, name, email, password_hash, must_change)
             VALUES (?, ?, ?, ?, ?, 1)",
        )
        .bind(self.builder_id)
        .bind(role.key())
        .bind(&user.name)
        .bind(&user.email)
        .bind(&user.password_hash)
        .execute(&self.pool)
        .await;
        Ok(unless_duplicate(added)?.is_some())
    }

    /// Which projects this user may see. Owners always see all of them.
    pub async fn access_of(&self, user: &User) -> Result<Access, StoreError> {
        if user.role != Role::Staff || user.all_projects {
            return Ok(Access::All);
        }
        let ids: Vec<u32> = sqlx::query_scalar(
            "SELECT project_id FROM user_projects WHERE user_id = ? AND builder_id = ?",
        )
        .bind(user.id)
        .bind(self.builder_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(Access::Only(BTreeSet::from_iter(ids)))
    }

    /// Returns false if this builder has no such sales staff, or not all of these projects.
    pub async fn save_access(&self, user_id: u32, access: &Access) -> Result<bool, StoreError> {
        let mut tx = self.begin().await?;
        let changed = sqlx::query(
            "UPDATE users SET all_projects = ? WHERE id = ? AND builder_id = ? AND role = 'staff'",
        )
        .bind(*access == Access::All)
        .bind(user_id)
        .bind(self.builder_id)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() == 0 {
            return Ok(false);
        }
        sqlx::query("DELETE FROM user_projects WHERE user_id = ? AND builder_id = ?")
            .bind(user_id)
            .bind(self.builder_id)
            .execute(&mut *tx)
            .await?;
        if let Access::Only(projects) = access {
            for project_id in projects {
                let added = sqlx::query(
                    "INSERT INTO user_projects (user_id, project_id, builder_id)
                     SELECT ?, id, builder_id FROM projects WHERE id = ? AND builder_id = ?",
                )
                .bind(user_id)
                .bind(project_id)
                .bind(self.builder_id)
                .execute(&mut *tx)
                .await?;
                if added.rows_affected() == 0 {
                    return Ok(false);
                }
            }
        }
        tx.commit().await?;
        Ok(true)
    }

    /// Returns false if this builder has no such user, or if nobody could manage the
    /// builder any more.
    pub async fn switch_user(&self, user_id: u32, active: bool) -> Result<bool, StoreError> {
        let mut tx = self.begin().await?;
        let changed = sqlx::query(
            "UPDATE users SET active = ?1 WHERE id = ?2 AND builder_id = ?3
             AND (?1 OR role <> 'owner' OR EXISTS (SELECT 1 FROM users other
                 WHERE other.builder_id = ?3 AND other.role = 'owner' AND other.active
                 AND other.id <> ?2))",
        )
        .bind(active)
        .bind(user_id)
        .bind(self.builder_id)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() == 0 {
            return Ok(false);
        }
        self.end_logins(&mut tx, user_id).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Gives a user a new starting password, logs them out and records who did it.
    /// Returns false if this builder has no such user.
    pub async fn reset_password(
        &self,
        user_id: u32,
        hash: &str,
        reset_by: u32,
        now: NaiveDateTime,
    ) -> Result<bool, StoreError> {
        let mut tx = self.begin().await?;
        let changed = sqlx::query(
            "UPDATE users SET password_hash = ?, must_change = 1 WHERE id = ? AND builder_id = ?",
        )
        .bind(hash)
        .bind(user_id)
        .bind(self.builder_id)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() == 0 {
            return Ok(false);
        }
        sqlx::query(
            "INSERT INTO password_resets (builder_id, user_id, reset_by, reset_at)
             VALUES (?, ?, ?, ?)",
        )
        .bind(self.builder_id)
        .bind(user_id)
        .bind(reset_by)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        self.end_logins(&mut tx, user_id).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// The latest resets first, at most 50.
    pub async fn password_resets(&self) -> Result<Vec<PasswordReset>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT r.reset_at, u.email, a.email AS by_email, a.role = 'admin' AS by_admin
             FROM password_resets r
             JOIN users u ON u.id = r.user_id AND u.builder_id = r.builder_id
             JOIN users a ON a.id = r.reset_by
             WHERE r.builder_id = ? ORDER BY r.id DESC LIMIT 50",
        )
        .bind(self.builder_id)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn end_logins(
        &self,
        tx: &mut sqlx::SqliteConnection,
        user_id: u32,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "DELETE FROM login_sessions
             WHERE user_id = (SELECT id FROM users WHERE id = ? AND builder_id = ?)",
        )
        .bind(user_id)
        .bind(self.builder_id)
        .execute(tx)
        .await?;
        Ok(())
    }
}
