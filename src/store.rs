//! What the app needs from storage. The rest of the app only uses `LeadStore`
//! and these plain types; `sqlite.rs` is the only file that knows about SQL.

use std::fmt;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};
use serde::{Serialize, Serializer};

use crate::cards::{Card, price_text};
use crate::projects::{Availability, CustomField, Kind, Project, Unit};
use crate::settings::Settings;

/// The lead used in the terminal chat until real ones arrive.
pub const FAKE_LEAD_ID: u32 = 1;
/// Demo Homes, which has everything from before there were several builders.
pub const FIRST_BUILDER_ID: u32 = 1;
/// After this a pending visit no longer counts and must be proposed again.
const PENDING_VISIT_HOURS: i64 = 24;

#[derive(Debug, Clone, PartialEq)]
pub struct Lead {
    pub id: u32,
    /// A label from us, such as "Web visitor 5". The buyer's own name is in `contact`.
    pub name: String,
    pub contact: Contact,
    pub requirements: Requirements,
    /// Answers to the builder's own questions.
    pub answers: Vec<Answer>,
    pub visits: Vec<Visit>,
    /// Use `pending_visit()` to read it, because it may have expired.
    pub pending: Option<PendingVisit>,
    pub alerts: Vec<Alert>,
    pub origin: Origin,
    /// The ids of every project this lead has to do with: asked about in the chat, from an
    /// ad, visited or bought.
    pub projects: Vec<u32>,
    /// A person marked this lead as sold. The AI can neither see nor change it.
    pub sold: bool,
    pub created_at: Option<NaiveDateTime>,
    pub last_message_at: Option<NaiveDateTime>,
}

impl Lead {
    /// The visit waiting for the buyer's yes, unless it is too old or its unit type
    /// is not available any more.
    pub fn pending_visit(&self, now: NaiveDateTime) -> Option<&PendingVisit> {
        self.recent_proposal(now)
            .filter(|p| p.visit.status == Availability::Available)
    }

    /// Like `pending_visit`, but also if it became Sold out or Hidden. Used to
    /// tell the buyer why it can't be booked.
    pub fn recent_proposal(&self, now: NaiveDateTime) -> Option<&PendingVisit> {
        self.pending
            .as_ref()
            .filter(|p| now - p.proposed_at < TimeDelta::hours(PENDING_VISIT_HOURS))
    }
}

/// Where a lead came from. Only `ad_project` is told to the AI.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Origin {
    /// The name of the campaign that brought the lead. None means Direct.
    pub campaign: Option<String>,
    /// The last campaign they came through. It can be the same one.
    pub latest_campaign: Option<String>,
    /// The project of that last campaign, if it is available.
    pub ad_project: Option<String>,
    /// Made by the demo-data command.
    pub demo: bool,
}

/// How to reach the buyer. None means they have not told us yet.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Contact {
    pub name: Option<String>,
    /// Always in one format, such as +919800000000.
    pub phone: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingVisit {
    pub visit: Visit,
    pub proposed_at: NaiveDateTime,
    /// A reply was sent after the proposal, so the buyer could see it.
    pub shown: bool,
    /// The buyer wrote again after that reply.
    pub answered: bool,
}

/// What the buyer wants. None means they have not told us yet.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Requirements {
    #[serde(rename = "type")]
    pub kind: Option<Kind>,
    pub area: Option<String>,
    pub bhk: Option<u8>,
    /// The most the buyer wants to pay, in exact rupees. The AI sees it as "₹88.45 lakh".
    #[serde(serialize_with = "as_price")]
    pub budget: Option<u64>,
}

fn as_price<S: Serializer>(rupees: &Option<u64>, serializer: S) -> Result<S::Ok, S::Error> {
    rupees.map(price_text).serialize(serializer)
}

/// What the buyer said to one of the builder's own questions. The question is kept as
/// it was asked, even if the builder changes it later.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Answer {
    pub question: String,
    pub answer: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Visit {
    pub project_name: String,
    pub project_id: u32,
    /// The unit type the buyer wants to see, such as "2 BHK Flat".
    pub unit: String,
    pub unit_id: u32,
    pub state: VisitState,
    /// The status of the unit type now, not when the visit was made. Also Hidden if the
    /// whole project is.
    pub status: Availability,
    pub list: PropertyList,
    pub date: NaiveDate,
    pub time: NaiveTime,
}

impl Visit {
    /// Sold out or Hidden, if the project is in the list that is used now. For another list
    /// nobody keeps the status up to date.
    pub fn problem(&self) -> Option<Availability> {
        let known = self.list == PropertyList::Current;
        (known && self.status != Availability::Available).then_some(self.status)
    }
}

/// Which list a visit's project is in. A builder has one list for each mode, and only
/// the one of today's mode is offered to buyers.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum PropertyList {
    #[default]
    Current,
    /// The builder's own list, while Connected mode is on.
    BuiltIn,
    /// Copies from a CRM that is not connected now.
    OtherCrm,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VisitState {
    Booked,
    /// Saved, but the builder's own system has not accepted it yet.
    Requested,
    /// The builder's own system said no.
    Refused,
}

impl VisitState {
    pub const ALL: [Self; 3] = [Self::Booked, Self::Requested, Self::Refused];

    /// Used in the database.
    pub fn key(&self) -> &'static str {
        match self {
            Self::Booked => "booked",
            Self::Requested => "requested",
            Self::Refused => "refused",
        }
    }
}

/// What happened when a pending visit was booked.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Booking {
    /// Really saved, with its alert.
    Booked,
    /// Saved here with an alert, but the team still has to confirm it.
    Requested,
    /// Not accepted. The team was alerted.
    Refused,
    /// The same visit was saved before.
    AlreadyBooked,
    /// It is Sold out, or Hidden or missing, and that is certain. Nothing was saved.
    NotAvailable(Availability),
}

/// Where the last project list was, for "show more".
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LastList {
    /// The first project of the page, from 0.
    pub start: u32,
    /// What the list was limited to, as tools.rs wrote it.
    pub filter: String,
    /// False if the reply with the list failed, so the buyer never saw it.
    pub seen: bool,
}

/// A new message for the salesperson.
#[derive(Debug, Clone, PartialEq)]
pub struct NewAlert {
    pub reason: String,
    pub summary: String,
    pub created_at: NaiveDateTime,
}

/// A saved alert.
#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    pub id: u32,
    pub reason: String,
    pub summary: String,
    pub created_at: NaiveDateTime,
    /// None while the alert is open.
    pub done_at: Option<NaiveDateTime>,
    /// Only for an alert about a visit.
    pub project_id: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sender {
    Buyer,
    Ai,
}

/// One message of the chat, as plain text.
#[derive(Debug, Clone, PartialEq)]
pub struct NewMessage {
    pub sender: Sender,
    pub text: String,
    pub sent_at: NaiveDateTime,
    /// The channel's own id for a buyer message, used to spot a retry.
    pub client_id: Option<String>,
    /// For the AI: the buyer message this answers.
    pub reply_to: Option<u32>,
    pub cards: Vec<Card>,
}

/// A saved message.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatMessage {
    pub id: u32,
    pub message: NewMessage,
}

/// `Send` means the work may move between threads, which the web server needs
/// because it answers many buyers at once.
pub trait LeadStore: Send + Sync {
    fn lead(&self, lead_id: u32) -> impl Future<Output = Result<Option<Lead>, StoreError>> + Send;
    fn all_leads(&self) -> impl Future<Output = Result<Vec<Lead>, StoreError>> + Send;
    fn save_requirements(
        &self,
        lead_id: u32,
        wants: &Requirements,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// Replaces an earlier answer to the same question.
    fn save_answer(
        &self,
        lead_id: u32,
        answer: &Answer,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// Every project with its unit types, by name, also what is Sold out or Hidden.
    /// Nothing of this may reach a buyer without `projects::for_buyers`.
    fn all_projects(&self) -> impl Future<Output = Result<Vec<Project>, StoreError>> + Send;
    /// Remembers that the buyer asked about this project.
    fn add_interest(
        &self,
        lead_id: u32,
        project_id: u32,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// Remembers if a search found something. Returns how many buyer messages in a row
    /// had a search that found nothing. More searches for one message count once.
    fn save_search_result(
        &self,
        lead_id: u32,
        found: bool,
    ) -> impl Future<Output = Result<u32, StoreError>> + Send;
    /// The project list this buyer asked for last.
    fn last_list(&self, lead_id: u32) -> impl Future<Output = Result<LastList, StoreError>> + Send;
    /// Remembers the list for the buyer message that is being answered.
    fn save_list(
        &self,
        lead_id: u32,
        start: u32,
        filter: &str,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// The builder's own fields, in the order they were added, also those switched off.
    fn custom_fields(&self) -> impl Future<Output = Result<Vec<CustomField>, StoreError>> + Send;

    fn save_contact(
        &self,
        lead_id: u32,
        contact: &Contact,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// Saves a visit for the buyer to confirm. It replaces an earlier one. Fails if
    /// the unit type is not available.
    fn propose_visit(
        &self,
        lead_id: u32,
        visit: &Visit,
        now: NaiveDateTime,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
    /// Turns the pending visit into a saved one with an alert: either all of it is
    /// saved or nothing. Only `Booking::Booked` means that it is booked. Fails if exactly
    /// this visit is not pending, or if its unit type is not available any more.
    fn book_visit(
        &self,
        lead_id: u32,
        visit: &Visit,
        alert: &NewAlert,
    ) -> impl Future<Output = Result<Booking, StoreError>> + Send;
    fn add_alert(
        &self,
        lead_id: u32,
        alert: &NewAlert,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    fn add_message(
        &self,
        lead_id: u32,
        message: &NewMessage,
    ) -> impl Future<Output = Result<u32, StoreError>> + Send;
    /// Returns false if there is no such open alert.
    fn mark_alert_done(
        &self,
        alert_id: u32,
        now: NaiveDateTime,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;

    /// Finds a buyer message by the channel's id, and the reply it got, if any.
    fn find_message(
        &self,
        lead_id: u32,
        client_id: &str,
    ) -> impl Future<Output = Result<Option<(ChatMessage, Option<ChatMessage>)>, StoreError>> + Send;
    /// The newest `limit` messages, oldest first.
    fn recent_messages(
        &self,
        lead_id: u32,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<ChatMessage>, StoreError>> + Send;
}

/// The builder's settings. They always stay in our own database.
pub trait SettingsStore: Send + Sync {
    /// The saved settings, or the defaults. Read again for every buyer message, so
    /// a change works at once.
    fn settings(&self) -> impl Future<Output = Result<Settings, StoreError>> + Send;
    fn save_settings(
        &self,
        settings: &Settings,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
}

/// Adding and editing projects, for builders who use our dashboard.
pub trait ProjectStore: Send + Sync {
    /// True if the projects are copies that can only be changed in the CRM.
    fn projects_are_read_only(&self) -> impl Future<Output = Result<bool, StoreError>> + Send;
    /// Saves a project and the unit types in it. Other unit types it has stay as they are.
    /// `id` is None for a new project. Returns its id, or None if the name is already used.
    fn save_project(
        &self,
        id: Option<u32>,
        project: &Project,
    ) -> impl Future<Output = Result<Option<u32>, StoreError>> + Send;
    /// Adds a unit type if its id is 0, or changes it. Values of fields that are switched
    /// off are kept as they are.
    fn save_unit(
        &self,
        project_id: u32,
        unit: &Unit,
    ) -> impl Future<Output = Result<u32, StoreError>> + Send;
    /// `id` is None for a new field. The type of an old field never changes, because
    /// its saved values would no longer fit. Returns false if the name is already used.
    fn save_field(
        &self,
        id: Option<u32>,
        field: &CustomField,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;
}

/// Which browser belongs to which lead. Separate from `LeadStore`, because this
/// stays in our own database even if a builder's leads live in their CRM.
pub trait SessionStore: Send + Sync {
    fn lead_for_session(
        &self,
        token_hash: &str,
    ) -> impl Future<Output = Result<Option<u32>, StoreError>> + Send;
    /// Creates a new lead for a new browser and returns the lead's id. `chat` is false
    /// for the contact form. None if a chat would be over the builder's monthly limit.
    fn start_session(
        &self,
        token_hash: &str,
        now: NaiveDateTime,
        chat: bool,
    ) -> impl Future<Output = Result<Option<u32>, StoreError>> + Send;
    /// If this lead may chat with the AI now. At the monthly limit only a chat that is
    /// still open may go on. With `start`, a lead from the contact form becomes a chat.
    fn may_chat(
        &self,
        lead_id: u32,
        now: NaiveDateTime,
        start: bool,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;
}

#[derive(Debug, PartialEq)]
pub struct StoreError(pub String);

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "The database had a problem: {}", self.0)
    }
}

impl std::error::Error for StoreError {}
