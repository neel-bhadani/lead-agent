//! Where leads are kept. For now that is memory, so everything is lost on exit.
//! In step 5 a database version of `LeadStore` replaces `MemoryStore`.

use chrono::{NaiveDate, NaiveTime};
use serde::Serialize;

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

/// A message already sent to the salesperson.
#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    pub reason: String,
    pub summary: String,
}

/// What the app needs from any storage.
pub trait LeadStore {
    fn find(&self, lead_id: u32) -> Option<Lead>;
    /// Replaces the stored lead that has the same id.
    fn save(&mut self, lead: Lead);
}

pub struct MemoryStore {
    leads: Vec<Lead>,
}

impl MemoryStore {
    pub fn with_fake_lead() -> Self {
        Self {
            leads: vec![Lead {
                id: FAKE_LEAD_ID,
                name: "Test Buyer".to_string(),
                requirements: Requirements::default(),
                visits: Vec::new(),
                alerts: Vec::new(),
            }],
        }
    }
}

impl LeadStore for MemoryStore {
    fn find(&self, lead_id: u32) -> Option<Lead> {
        self.leads.iter().find(|l| l.id == lead_id).cloned()
    }

    fn save(&mut self, lead: Lead) {
        self.leads.retain(|l| l.id != lead.id);
        self.leads.push(lead);
    }
}
