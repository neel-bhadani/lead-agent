//! What the app needs from storage. The rest of the app only uses `LeadStore`
//! and these plain types; `sqlite.rs` is the only file that knows about SQL.

use std::fmt;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use serde::Serialize;

use crate::projects::Project;

/// The lead used in the terminal chat until real ones arrive.
pub const FAKE_LEAD_ID: u32 = 1;

#[derive(Debug, Clone, PartialEq)]
pub struct Lead {
    pub id: u32,
    pub name: String,
    pub requirements: Requirements,
    pub visits: Vec<Visit>,
    pub alerts: Vec<Alert>,
}

/// What the buyer wants. None means they have not told us yet.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Requirements {
    pub area: Option<String>,
    pub bhk: Option<u8>,
    pub max_price_lakh: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Visit {
    pub project_name: String,
    pub date: NaiveDate,
    pub time: NaiveTime,
}

/// A message for the salesperson.
#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    pub reason: String,
    pub summary: String,
    pub created_at: NaiveDateTime,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sender {
    Buyer,
    Ai,
}

/// One line of the chat, as plain text.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatMessage {
    pub sender: Sender,
    pub text: String,
    pub sent_at: NaiveDateTime,
}

pub trait LeadStore {
    async fn lead(&self, lead_id: u32) -> Result<Option<Lead>, StoreError>;
    async fn all_leads(&self) -> Result<Vec<Lead>, StoreError>;
    async fn save_requirements(&self, lead_id: u32, wants: &Requirements)
    -> Result<(), StoreError>;

    async fn search_projects(
        &self,
        area: &str,
        bhk: u8,
        max_price_lakh: u32,
    ) -> Result<Vec<Project>, StoreError>;
    /// Finds a project by its full name, in any letter case.
    async fn find_project(&self, name: &str) -> Result<Option<Project>, StoreError>;

    /// Saves the visit and its alert together: either both are saved or neither.
    /// Returns false if the same visit is already booked.
    async fn book_visit(
        &self,
        lead_id: u32,
        visit: &Visit,
        alert: &Alert,
    ) -> Result<bool, StoreError>;
    async fn add_alert(&self, lead_id: u32, alert: &Alert) -> Result<(), StoreError>;

    async fn add_message(&self, lead_id: u32, message: &ChatMessage) -> Result<(), StoreError>;
    /// The newest `limit` messages, oldest first.
    async fn recent_messages(
        &self,
        lead_id: u32,
        limit: u32,
    ) -> Result<Vec<ChatMessage>, StoreError>;
}

#[derive(Debug, PartialEq)]
pub struct StoreError(pub String);

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "The database had a problem: {}", self.0)
    }
}

impl std::error::Error for StoreError {}
