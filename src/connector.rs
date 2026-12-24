//! The store that the whole app uses. In Built-in mode it is just our own database. In
//! Connected mode it also keeps the builder's CRM up to date. Nobody else needs to know
//! which mode is on: the agent and the tools only see `LeadStore` and `Booking`.
//!
//! Every change is first saved in our own database, together with a line in the queue.
//! So a CRM that is down, or a crash of our app, can never lose a change.

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{NaiveDateTime, TimeDelta};
use reqwest::Url;
use tokio::sync::Mutex;

use crate::crm::{Change, Connection, Crm, CrmError, Job, QueueItem, build_request};
use crate::projects::{Availability, CustomField, Project, Unit};
use crate::secrets::MasterKey;
use crate::settings::Settings;
use crate::sqlite::SqliteStore;
use crate::store::{
    Answer, Booking, ChatMessage, Contact, LastList, Lead, LeadStore, NewAlert, NewMessage,
    ProjectStore, Requirements, SessionStore, SettingsStore, StoreError, Visit, VisitState,
};

/// How often the CRM's properties are copied.
const SYNC_EVERY: Duration = Duration::from_secs(5 * 60);
/// How often we look for changes that are due.
const SEND_EVERY: Duration = Duration::from_secs(5);
/// The wait after the first failed try. It doubles each time, up to an hour.
const FIRST_WAIT_SECONDS: i64 = 30;
const MAX_WAIT_SECONDS: i64 = 60 * 60;

/// What the Connection page needs.
pub trait ConnectionStore: Send + Sync {
    /// If a CRM on this computer is allowed.
    fn dev_mode(&self) -> bool;
    /// If there is a master key to lock CRM keys with.
    fn can_save_keys(&self) -> bool;
    /// If a key is saved that works for this address. The key itself is never returned.
    fn has_key(&self, address: &str) -> impl Future<Output = Result<bool, StoreError>> + Send;
    fn connection(&self) -> impl Future<Output = Result<Connection, StoreError>> + Send;
    fn save_connection(
        &self,
        connection: &Connection,
        key: KeyChange,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
    /// Reads the properties without saving anything. Returns a note for the page. Without
    /// `new_key` the saved one is used.
    fn test_connection(
        &self,
        connection: &Connection,
        new_key: Option<&str>,
    ) -> impl Future<Output = Result<Result<String, CrmError>, StoreError>> + Send;
    /// Copies the properties now and sends everything that waits. The result is in
    /// `connection()` and `queue()`.
    fn sync_now(&self) -> impl Future<Output = Result<(), StoreError>> + Send;
    /// Like `sync_now`, but failed changes get another chance too.
    fn try_again(&self) -> impl Future<Output = Result<(), StoreError>> + Send;
    fn queue(&self) -> impl Future<Output = Result<Vec<QueueItem>, StoreError>> + Send;
}

/// What the CRM says about one property right before a visit is booked. Only Sold, Hidden
/// and Missing mean that it is gone. With the last two we simply don't know.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PropertyCheck {
    Available,
    Sold,
    Hidden,
    Missing,
    Unreachable(CrmError),
    Unexpected(CrmError),
}

impl PropertyCheck {
    fn failed(error: CrmError) -> Self {
        if error.is_unreachable() {
            Self::Unreachable(error)
        } else {
            Self::Unexpected(error)
        }
    }
}

/// For the terminal. The texts of the errors are our own.
impl std::fmt::Display for PropertyCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Available => write!(f, "available"),
            Self::Sold => write!(f, "sold"),
            Self::Hidden => write!(f, "hidden"),
            Self::Missing => write!(f, "missing"),
            Self::Unreachable(error) => write!(f, "CRM not reachable. {error}"),
            Self::Unexpected(error) => write!(f, "unexpected CRM answer. {error}"),
        }
    }
}

/// What all builders' connections share. The keys themselves are in the database, locked
/// with the master key.
#[derive(Clone)]
pub struct CrmAccess {
    /// Has no key.
    pub client: Crm,
    /// None if MASTER_KEY is not set. Then no CRM key can be saved or used.
    pub master_key: Option<MasterKey>,
}

/// What to do with the saved CRM key. It has no `Debug` on purpose.
pub enum KeyChange {
    Keep,
    Replace(String),
    Remove,
}

/// A saved key only opens for the same builder and the same server. So a new address
/// can't be used to send somebody the old key.
fn key_label(builder_id: u32, address: &str) -> String {
    let server = Url::parse(address).map(|url| url.origin().ascii_serialization());
    format!("{builder_id} {}", server.unwrap_or_default())
}

/// One builder's store with the CRM behind it. Each builder has their own, so waiting
/// for one CRM never holds up another builder.
///
/// Cheap to clone: every clone shares the same database and queue.
#[derive(Clone)]
pub struct Connector {
    local: SqliteStore,
    access: CrmAccess,
    clock: fn() -> NaiveDateTime,
    /// Held while one change is sent, so that two tasks never send the same one.
    sending: Arc<Mutex<()>>,
}

impl Connector {
    pub fn new(local: SqliteStore, access: CrmAccess, clock: fn() -> NaiveDateTime) -> Self {
        Self {
            local,
            access,
            clock,
            sending: Arc::default(),
        }
    }

    /// The parts that have nothing to do with a CRM: users and usage.
    pub fn local(&self) -> &SqliteStore {
        &self.local
    }

    /// The CRM client with this builder's key. Read from the database every time, so a
    /// new key works at once.
    async fn crm(&self, address: &str) -> Result<Crm, StoreError> {
        let locked = self.local.locked_key().await?;
        let key = locked.zip(self.access.master_key.as_ref());
        let key = key.and_then(|(locked, master)| {
            master.unlock(&key_label(self.local.builder_id(), address), &locked)
        });
        Ok(self.access.client.with_key(key.as_deref()))
    }

    /// Takes over CRM_API_KEY, which was in .env before there were several builders.
    /// Only once, so a key that is removed later doesn't come back. True if it was used.
    pub async fn import_key(&self, key: &str) -> Result<bool, StoreError> {
        let connection = self.local.connection().await?;
        if key.trim().is_empty()
            || connection.url.is_empty()
            || self.access.master_key.is_none()
            || self.local.locked_key().await?.is_some()
            || !self.local.start_seed("crm key from .env").await?
        {
            return Ok(false);
        }
        let key = KeyChange::Replace(key.trim().to_string());
        self.save_connection(&connection, key).await?;
        Ok(true)
    }

    /// Runs next to the web server for as long as it runs.
    pub async fn work(self) {
        let id = self.local.builder_id();
        let mut next_sync = Instant::now();
        loop {
            if Instant::now() >= next_sync {
                if let Err(error) = self.sync().await {
                    eprintln!("Builder {id}: could not copy the CRM's properties. {error}");
                }
                next_sync = Instant::now() + SYNC_EVERY;
            }
            if let Err(error) = self.send_waiting(None, None).await {
                eprintln!("Builder {id}: could not send changes to the CRM. {error}");
            }
            tokio::time::sleep(SEND_EVERY).await;
        }
    }

    /// Copies the CRM's properties, in Connected mode.
    async fn sync(&self) -> Result<(), StoreError> {
        let connection = self.local.connection().await?;
        if !connection.connected {
            return Ok(());
        }
        let source = connection.source();
        let fields = self.local.custom_fields().await?;
        match self
            .crm(&connection.url)
            .await?
            .properties(&connection, &fields)
            .await
        {
            Ok(listing) => {
                let projects = listing.projects();
                self.local.save_copies(source, &projects).await?;
                let now = (self.clock)();
                self.local
                    .save_sync(source, Some(now), &listing.note())
                    .await?;
                if !connection.sync_ok {
                    // The CRM is back, so don't wait any longer.
                    self.local.wake_queue(None).await?;
                }
                println!(
                    "[crm] Builder {}: {}",
                    self.local.builder_id(),
                    listing.note()
                );
            }
            Err(error) => {
                eprintln!(
                    "[crm] Builder {}: properties were not copied. {error}",
                    self.local.builder_id()
                );
                let note = error.to_string();
                self.local.save_sync(source, None, &note).await?;
            }
        }
        Ok(())
    }

    /// Reads one property from the CRM and updates our copy, if the answer is clear.
    async fn check_property(
        &self,
        connection: &Connection,
        lead_id: u32,
        unit_id: u32,
    ) -> Result<PropertyCheck, StoreError> {
        let check = self.read_property(connection, unit_id).await?;
        println!("[crm] Lead {lead_id}: unit type {unit_id} -> {check}");
        Ok(check)
    }

    async fn read_property(
        &self,
        connection: &Connection,
        unit_id: u32,
    ) -> Result<PropertyCheck, StoreError> {
        let source = connection.source();
        let Some(crm_id) = self.local.unit_crm_id(source, unit_id).await? else {
            return Ok(PropertyCheck::Missing);
        };
        let fields = self.local.custom_fields().await?;
        let unit = match self
            .crm(&connection.url)
            .await?
            .property(connection, &fields, &crm_id)
            .await
        {
            Ok(unit) => unit,
            Err(error) => return Ok(PropertyCheck::failed(error)),
        };
        self.local
            .update_copy(source, unit_id, unit.as_ref())
            .await?;
        Ok(match unit.map(|unit| unit.status) {
            Some(Availability::Available) => PropertyCheck::Available,
            Some(Availability::SoldOut) => PropertyCheck::Sold,
            Some(Availability::Hidden) => PropertyCheck::Hidden,
            None => PropertyCheck::Missing,
        })
    }

    /// Sends the changes that are due, for one lead or for all, until the queue is empty
    /// or the CRM has a problem. `checked` is a unit type that is known to be available.
    async fn send_waiting(
        &self,
        lead_id: Option<u32>,
        checked: Option<u32>,
    ) -> Result<(), StoreError> {
        loop {
            let _sending = self.sending.lock().await;
            let connection = self.local.connection().await?;
            if !connection.connected {
                return Ok(());
            }
            let Some(job) = self.local.take_job((self.clock)(), lead_id).await? else {
                return Ok(());
            };
            let line = format!("[crm] Lead {}: {}", job.lead_id, job.change.name());
            let error = match self.send(&connection, job.clone(), checked).await? {
                Ok(()) => {
                    println!("{line} -> sent");
                    continue;
                }
                Err(error) => error,
            };
            eprintln!("{line} -> {error}");

            let note = error.to_string();
            if let (Change::Visit { visit_id, .. }, CrmError::Refused) = (&job.change, error) {
                self.local.visit_refused(&job, *visit_id).await?;
            } else if error.is_temporary() {
                // After an unclear answer the same request must be repeated, until the
                // CRM gives a clear one.
                let start_again = job.request.is_none() && !error.may_have_saved();
                let until = (self.clock)() + wait_after(job.attempts);
                self.local
                    .job_postponed(&job, until, &note, start_again)
                    .await?;
                return Ok(());
            } else {
                let start_again = !error.may_have_saved();
                self.local.job_failed(&job, &note, start_again).await?;
            }
        }
    }

    async fn send(
        &self,
        connection: &Connection,
        mut job: Job,
        checked: Option<u32>,
    ) -> Result<Result<(), CrmError>, StoreError> {
        let request = match job.request.clone() {
            Some(request) => request,
            None => {
                if let Change::Visit { unit_id, .. } = job.change
                    && checked != Some(unit_id)
                {
                    let check = self.check_property(connection, job.lead_id, unit_id);
                    match check.await? {
                        PropertyCheck::Available => {}
                        PropertyCheck::Sold | PropertyCheck::Hidden | PropertyCheck::Missing => {
                            return Ok(Err(CrmError::Refused));
                        }
                        PropertyCheck::Unreachable(error) | PropertyCheck::Unexpected(error) => {
                            // Reading saved nothing in the CRM.
                            let unsure = error.may_have_saved();
                            return Ok(Err(if unsure { CrmError::Down } else { error }));
                        }
                    }
                }
                let request = match build_request(&connection.mapping, &job.change) {
                    Ok(request) => request,
                    Err(error) => return Ok(Err(error)),
                };
                job.request = Some(request.clone());
                self.local.save_request(&job).await?;
                request
            }
        };

        let crm_id = match self
            .crm(&connection.url)
            .await?
            .send(connection, &request, &job.request_id)
            .await
        {
            Ok(crm_id) => crm_id,
            Err(error) => return Ok(Err(error)),
        };
        if matches!(job.change, Change::Lead { crm_id: None, .. }) && crm_id.is_none() {
            return Ok(Err(CrmError::Unreadable));
        }
        self.local.job_sent(&job, crm_id.as_deref()).await?;
        Ok(Ok(()))
    }

    /// Tries to get a saved visit into the CRM right now, while the buyer waits.
    async fn confirm_visit(
        &self,
        lead_id: u32,
        visit_id: u32,
        unit_id: u32,
    ) -> Result<VisitState, StoreError> {
        self.local.wake_queue(Some(lead_id)).await?;
        self.send_waiting(Some(lead_id), Some(unit_id)).await?;
        self.local.visit_state(visit_id).await
    }
}

/// 30 seconds, then 1, 2, 4 ... minutes, up to an hour. The random part stops many
/// changes from all coming back at the same moment.
fn wait_after(attempts: u32) -> TimeDelta {
    let doublings = attempts.saturating_sub(1).min(10);
    let wait = (FIRST_WAIT_SECONDS << doublings).min(MAX_WAIT_SECONDS);
    TimeDelta::seconds(wait + fastrand::i64(0..=wait / 10))
}

impl ConnectionStore for Connector {
    fn dev_mode(&self) -> bool {
        self.access.client.dev_mode()
    }

    fn can_save_keys(&self) -> bool {
        self.access.master_key.is_some()
    }

    async fn has_key(&self, address: &str) -> Result<bool, StoreError> {
        Ok(self.crm(address).await?.has_key())
    }

    async fn connection(&self) -> Result<Connection, StoreError> {
        self.local.connection().await
    }

    async fn save_connection(
        &self,
        connection: &Connection,
        key: KeyChange,
    ) -> Result<(), StoreError> {
        // Not while a change is being sent with the old address.
        let _sending = self.sending.lock().await;
        match key {
            KeyChange::Keep => {}
            KeyChange::Remove => self.local.save_locked_key(None).await?,
            KeyChange::Replace(key) => {
                let label = key_label(self.local.builder_id(), &connection.url);
                let master = self.access.master_key.as_ref();
                let locked = master.and_then(|master| master.lock(&label, &key));
                let locked = locked.ok_or(StoreError("the CRM key can't be saved".to_string()))?;
                self.local.save_locked_key(Some(&locked)).await?;
            }
        }
        self.local.save_connection(connection).await
    }

    async fn test_connection(
        &self,
        connection: &Connection,
        new_key: Option<&str>,
    ) -> Result<Result<String, CrmError>, StoreError> {
        let fields = self.local.custom_fields().await?;
        let crm = match new_key {
            Some(_) => self.access.client.with_key(new_key),
            None => self.crm(&connection.url).await?,
        };
        let listing = crm.properties(connection, &fields).await;
        Ok(listing.map(|listing| listing.note()))
    }

    async fn sync_now(&self) -> Result<(), StoreError> {
        self.sync().await?;
        if self.local.connection().await?.sync_ok {
            self.local.wake_queue(None).await?;
            // The page doesn't wait for a long queue. The worker sends the rest.
            let sending = self.send_waiting(None, None);
            if let Ok(result) = tokio::time::timeout(Duration::from_secs(15), sending).await {
                result?;
            }
        }
        Ok(())
    }

    async fn try_again(&self) -> Result<(), StoreError> {
        self.local.retry_failed().await?;
        self.sync_now().await
    }

    async fn queue(&self) -> Result<Vec<QueueItem>, StoreError> {
        self.local.queue_items().await
    }
}

/// Everything except `book_visit` goes straight to our own database, which also fills
/// the queue in Connected mode.
impl LeadStore for Connector {
    async fn book_visit(
        &self,
        lead_id: u32,
        visit: &Visit,
        alert: &NewAlert,
    ) -> Result<Booking, StoreError> {
        let connection = self.local.connection().await?;
        if !connection.connected {
            return self.local.book_visit(lead_id, visit, alert).await;
        }

        // Our copy may be some minutes old, so ask the CRM again.
        let check = self.check_property(&connection, lead_id, visit.unit_id);
        let certain = match check.await? {
            PropertyCheck::Available => true,
            PropertyCheck::Sold => return Ok(Booking::NotAvailable(Availability::SoldOut)),
            PropertyCheck::Hidden | PropertyCheck::Missing => {
                return Ok(Booking::NotAvailable(Availability::Hidden));
            }
            // We don't know, so the team has to confirm the visit.
            PropertyCheck::Unreachable(_) | PropertyCheck::Unexpected(_) => false,
        };
        let saved = self.local.request_visit(lead_id, visit, alert).await?;
        let Some(visit_id) = saved else {
            return Ok(Booking::AlreadyBooked);
        };
        if !certain {
            return Ok(Booking::Requested);
        }
        // From here the visit is saved, so a problem means "requested", not "failed".
        let state = self.confirm_visit(lead_id, visit_id, visit.unit_id);
        Ok(match state.await {
            Ok(VisitState::Booked) => Booking::Booked,
            Ok(VisitState::Refused) => Booking::Refused,
            Ok(VisitState::Requested) => Booking::Requested,
            Err(error) => {
                eprintln!("{error}");
                Booking::Requested
            }
        })
    }

    async fn lead(&self, lead_id: u32) -> Result<Option<Lead>, StoreError> {
        self.local.lead(lead_id).await
    }

    async fn all_leads(&self) -> Result<Vec<Lead>, StoreError> {
        self.local.all_leads().await
    }

    async fn save_requirements(&self, id: u32, wants: &Requirements) -> Result<(), StoreError> {
        self.local.save_requirements(id, wants).await
    }

    async fn save_answer(&self, lead_id: u32, answer: &Answer) -> Result<(), StoreError> {
        self.local.save_answer(lead_id, answer).await
    }

    async fn save_contact(&self, lead_id: u32, contact: &Contact) -> Result<(), StoreError> {
        self.local.save_contact(lead_id, contact).await
    }

    async fn all_projects(&self) -> Result<Vec<Project>, StoreError> {
        self.local.all_projects().await
    }

    async fn add_interest(&self, lead_id: u32, project_id: u32) -> Result<(), StoreError> {
        self.local.add_interest(lead_id, project_id).await
    }

    async fn save_search_result(&self, lead_id: u32, found: bool) -> Result<u32, StoreError> {
        self.local.save_search_result(lead_id, found).await
    }

    async fn last_list(&self, lead_id: u32) -> Result<LastList, StoreError> {
        self.local.last_list(lead_id).await
    }

    async fn save_list(&self, lead_id: u32, start: u32, filter: &str) -> Result<(), StoreError> {
        self.local.save_list(lead_id, start, filter).await
    }

    async fn custom_fields(&self) -> Result<Vec<CustomField>, StoreError> {
        self.local.custom_fields().await
    }

    async fn propose_visit(
        &self,
        lead_id: u32,
        visit: &Visit,
        now: NaiveDateTime,
    ) -> Result<(), StoreError> {
        self.local.propose_visit(lead_id, visit, now).await
    }

    async fn add_alert(&self, lead_id: u32, alert: &NewAlert) -> Result<(), StoreError> {
        self.local.add_alert(lead_id, alert).await
    }

    async fn add_message(&self, lead_id: u32, message: &NewMessage) -> Result<u32, StoreError> {
        self.local.add_message(lead_id, message).await
    }

    async fn mark_alert_done(&self, alert_id: u32, now: NaiveDateTime) -> Result<bool, StoreError> {
        self.local.mark_alert_done(alert_id, now).await
    }

    async fn find_message(
        &self,
        lead_id: u32,
        client_id: &str,
    ) -> Result<Option<(ChatMessage, Option<ChatMessage>)>, StoreError> {
        self.local.find_message(lead_id, client_id).await
    }

    async fn recent_messages(
        &self,
        lead_id: u32,
        limit: u32,
    ) -> Result<Vec<ChatMessage>, StoreError> {
        self.local.recent_messages(lead_id, limit).await
    }
}

impl SettingsStore for Connector {
    async fn settings(&self) -> Result<Settings, StoreError> {
        self.local.settings().await
    }

    async fn save_settings(&self, settings: &Settings) -> Result<(), StoreError> {
        self.local.save_settings(settings).await
    }
}

impl Connector {
    async fn check_own_list(&self) -> Result<(), StoreError> {
        if self.projects_are_read_only().await? {
            let message = "projects can only be changed in the CRM";
            return Err(StoreError(message.to_string()));
        }
        Ok(())
    }

    /// See `SqliteStore::import_projects`.
    pub async fn import_projects(&self, projects: &[Project]) -> Result<bool, StoreError> {
        self.check_own_list().await?;
        self.local.import_projects(projects).await
    }
}

impl ProjectStore for Connector {
    async fn projects_are_read_only(&self) -> Result<bool, StoreError> {
        Ok(self.local.connection().await?.connected)
    }

    async fn save_project(
        &self,
        id: Option<u32>,
        project: &Project,
    ) -> Result<Option<u32>, StoreError> {
        self.check_own_list().await?;
        self.local.save_project(id, project).await
    }

    async fn save_unit(&self, project_id: u32, unit: &Unit) -> Result<u32, StoreError> {
        self.check_own_list().await?;
        self.local.save_unit(project_id, unit).await
    }

    async fn save_field(&self, id: Option<u32>, field: &CustomField) -> Result<bool, StoreError> {
        self.local.save_field(id, field).await
    }
}

impl SessionStore for Connector {
    async fn lead_for_session(&self, token_hash: &str) -> Result<Option<u32>, StoreError> {
        self.local.lead_for_session(token_hash).await
    }

    async fn start_session(
        &self,
        token_hash: &str,
        now: NaiveDateTime,
        chat: bool,
    ) -> Result<Option<u32>, StoreError> {
        self.local.start_session(token_hash, now, chat).await
    }

    async fn may_chat(
        &self,
        lead_id: u32,
        now: NaiveDateTime,
        start: bool,
    ) -> Result<bool, StoreError> {
        self.local.may_chat(lead_id, now, start).await
    }
}

/// Helpers for tests in any file.
#[cfg(test)]
pub mod testing {
    use super::*;

    /// With a master key, and with the fake CRM on this computer allowed.
    pub fn access() -> CrmAccess {
        CrmAccess {
            client: Crm::new(true).unwrap(),
            master_key: crate::secrets::testing::master_key(),
        }
    }

    impl Connector {
        pub async fn find_project(&self, name: &str) -> Result<Option<Project>, StoreError> {
            self.local.find_project(name).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::access;
    use super::*;
    use crate::fake_crm::testing::{DOWN, FINE, KEY, LOSES_ANSWERS, Running, connection};
    use crate::llm::ToolCall;
    use crate::projects::{Kind, ProjectType};
    use crate::sqlite::testing::{open_in, temp_dir};
    use crate::store::Sender;
    use crate::tools::{Toolbox, lead_json};
    use serde_json::{Value, json};
    use std::cell::Cell;
    use tempfile::TempDir;

    thread_local! {
        /// Minutes since the start of the test. Each test has its own thread.
        static MINUTES: Cell<i64> = const { Cell::new(0) };
    }

    fn clock() -> NaiveDateTime {
        let start: NaiveDateTime = "2026-12-22T14:30:00".parse().unwrap();
        start + TimeDelta::minutes(MINUTES.get())
    }

    fn wait(minutes: i64) {
        MINUTES.set(MINUTES.get() + minutes);
    }

    /// Our app connected to a running fake CRM, with its properties copied.
    struct World {
        store: Connector,
        crm: Running,
        _dir: TempDir,
    }

    async fn world() -> World {
        let dir = temp_dir();
        let crm = Running::start(&dir, 0).await;
        let store = store_in(&dir).await;
        connect(&store, &crm.url).await;
        store.sync().await.unwrap();
        World {
            store,
            crm,
            _dir: dir,
        }
    }

    async fn store_in(dir: &TempDir) -> Connector {
        Connector::new(open_in(dir).await, access(), clock)
    }

    fn new_key(key: &str) -> KeyChange {
        KeyChange::Replace(key.to_string())
    }

    async fn connect(store: &Connector, url: &str) {
        let fields = store.custom_fields().await.unwrap();
        let connection = connection(url, &fields);
        store
            .save_connection(&connection, new_key(KEY))
            .await
            .unwrap();
    }

    async fn call(store: &Connector, tool: &str, args: Value) -> Value {
        let toolbox = Toolbox {
            store: store.clone(),
            lead_id: 1,
        };
        let text = match tool {
            "propose_site_visit" => format!("{} tomorrow at 4:30", args["project_name"]),
            _ => "Yes".to_string(),
        };
        let call = ToolCall {
            id: None,
            name: tool.to_string(),
            args,
        };
        toolbox.run(call, clock(), &text).await.0.output
    }

    /// Everything up to the buyer's yes for a visit to Fake Lotus Heights.
    async fn propose(store: &Connector) {
        let contact = json!({ "name": "Asha Test", "phone": "9800000000" });
        call(store, "save_contact", contact).await;
        let visit = json!({ "project_name": "Fake Lotus Heights", "date_words": "tomorrow", "time_words": "4:30" });
        let output = call(store, "propose_site_visit", visit).await;
        assert!(output["pending_visit"].is_object(), "{output}");
        for sender in [Sender::Ai, Sender::Buyer] {
            let message = NewMessage {
                sender,
                text: "Test".to_string(),
                sent_at: clock(),
                client_id: None,
                reply_to: None,
                cards: vec![],
            };
            store.add_message(1, &message).await.unwrap();
        }
    }

    async fn book(store: &Connector) -> Value {
        call(store, "book_site_visit", json!({})).await
    }

    async fn lead(store: &Connector) -> Lead {
        store.lead(1).await.unwrap().unwrap()
    }

    async fn send(store: &Connector) {
        store.send_waiting(None, None).await.unwrap();
    }

    async fn project(store: &Connector, name: &str) -> Project {
        store.find_project(name).await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn properties_are_copied_with_the_mapped_names() {
        let world = world().await;
        let store = &world.store;

        let flat = project(store, "Fake Lotus Heights").await;
        let unit = &flat.units[0];
        assert_eq!((unit.kind, unit.bhk), (Kind::Flat, Some(2)));
        assert_eq!(unit.price_from, 8_845_000); // exact, not rounded to lakh
        assert_eq!(unit.size_sqft, Some(1080));
        assert_eq!(unit.status, Availability::Available);
        assert_eq!(flat.area, "Baner");
        assert_eq!(flat.kind, ProjectType::Apartment); // from its unit type
        assert_eq!(flat.possession_date, "2027-08-31".parse().ok());
        // The garden is null in the CRM, so it stays unknown.
        let features = |p: &Project| -> Vec<String> {
            let features = p.units[0].features.iter();
            features
                .map(|f| format!("{}: {}", f.field.name, f.value))
                .collect()
        };
        assert_eq!(features(&flat), ["Parking spaces: 1"]);
        let villa = project(store, "Fake Peacock Villa").await;
        assert_eq!(features(&villa), ["Parking spaces: 2", "Garden: Yes"]);

        let shop = project(store, "Fake Corner Shop").await;
        let shop = &shop.units[0];
        assert_eq!((shop.status, shop.bhk), (Availability::SoldOut, None));
        let office = project(store, "Fake Cloud Office").await;
        assert_eq!(office.units[0].status, Availability::Hidden);

        // Our own properties are away in Connected mode, and come back unchanged.
        assert_eq!(store.all_projects().await.unwrap().len(), 7);
        let mut connection = store.connection().await.unwrap();
        assert_eq!(connection.last_sync_at, Some(clock()));
        connection.connected = false;
        store
            .save_connection(&connection, KeyChange::Keep)
            .await
            .unwrap();
        assert_eq!(store.all_projects().await.unwrap().len(), 10);
        assert_eq!(store.find_project("Fake Lotus Heights").await, Ok(None));
    }

    #[tokio::test]
    async fn items_with_the_same_project_name_become_one_project() {
        let world = world().await;
        let (store, crm) = (&world.store, &world.crm);
        let town = project(store, "Fake River Town").await;
        assert_eq!(town.kind, ProjectType::MixedUse);
        let units = |town: &Project| -> Vec<(String, Option<u32>, &str)> {
            let units = town.units.iter();
            units
                .map(|u| (u.label.clone(), u.units_left, u.status.name()))
                .collect()
        };
        assert_eq!(
            units(&town),
            [
                ("1 BHK Flat".to_string(), Some(0), "Sold out"),
                ("Shop".to_string(), Some(2), "Available"),
                ("2 BHK Flat".to_string(), Some(8), "Available"),
                ("3 BHK Flat".to_string(), Some(3), "Available"),
            ]
        );
        let shops = call(store, "list_projects", json!({ "type": "Shop" })).await;
        assert_eq!(shops["projects"][0]["name"], "Fake River Town");

        // A new sync keeps the same ids, also if a detail changed.
        crm.run_sql("UPDATE units SET units_free = 1 WHERE unit_id = 511")
            .await;
        store.sync().await.unwrap();
        let again = project(store, "Fake River Town").await;
        assert_eq!(again.id, town.id);
        assert_eq!(units(&again)[2].1, Some(1));
        let ids = |p: &Project| p.units.iter().map(|u| u.id).collect::<Vec<_>>();
        assert_eq!(ids(&again), ids(&town));
    }

    #[tokio::test]
    async fn a_crm_without_projects_makes_each_item_its_own_project() {
        let dir = temp_dir();
        let crm = Running::start(&dir, 0).await;
        let store = store_in(&dir).await;
        connect(&store, &crm.url).await;
        // The mapping as it was saved before projects had unit types.
        let mut connection = store.connection().await.unwrap();
        for name in ["project", "project_type", "units_left"] {
            connection.mapping.names.remove(name);
        }
        let saved = store.save_connection(&connection, KeyChange::Keep).await;
        saved.unwrap();
        store.sync().await.unwrap();

        let all = store.all_projects().await.unwrap();
        assert_eq!(all.len(), 10);
        assert!(all.iter().all(|project| project.units.len() == 1));
        let shop = project(&store, "River Town shop").await;
        assert_eq!(shop.kind, ProjectType::Commercial);
        assert_eq!(shop.units[0].units_left, None);
        propose(&store).await;
        assert!(book(&store).await["booked"].is_object());
        assert_eq!(crm.count("bookings").await, 1);

        // Mapping the project name later moves the unit types and what belongs to them.
        let visit = lead(&store).await.visits[0].clone();
        connect(&store, &crm.url).await;
        store.sync().await.unwrap();
        assert_eq!(project(&store, "Fake River Town").await.units.len(), 4);
        let after = lead(&store).await.visits[0].clone();
        assert_eq!(after.unit_id, visit.unit_id);
        assert_eq!(after.project_name, "Fake Lotus Heights");
    }

    #[tokio::test]
    async fn searches_and_lists_work_with_copied_properties() {
        let world = world().await;
        let store = &world.store;
        let search = async |budget: &str| {
            let wants = json!({ "area": "Baner", "bhk": 2, "budget": budget });
            call(store, "search_projects", wants).await
        };

        // The price is 8845000, so exactly this budget is a match.
        let found = search("8845000").await;
        assert_eq!(
            found["matches"][0]["unit_types"][0]["price"],
            "from ₹88.45 lakh"
        );
        let none = search("88.44 lakh").await;
        assert_eq!(none["matches"], json!([]));
        let closest = none["closest_options"].as_array().unwrap();
        assert_eq!(closest.len(), 2); // the other one is in Kharadi
        assert_eq!(closest[0]["name"], "Fake Lotus Heights");
        let expected = json!(["Starts ₹1,000 above your budget"]);
        assert_eq!(closest[0]["differences"], expected);

        // The shop is Sold and the office is Hidden in the CRM.
        let list = call(store, "list_projects", json!({})).await;
        assert_eq!(list["total_projects"], 5);
        assert_eq!(list["types"], json!(["Flat", "Villa", "Plot", "Shop"]));
        assert_eq!(list["areas"], json!(["Baner", "Kharadi", "Talegaon"]));
        let text = list.to_string();
        for name in ["Corner Shop", "Cloud Office", "Demo", "Hinjewadi"] {
            assert!(!text.contains(name), "{name} is listed");
        }
    }

    #[tokio::test]
    async fn a_booking_puts_the_lead_visit_and_alert_in_the_crm() {
        let world = world().await;
        let (store, crm) = (&world.store, &world.crm);
        let wants = json!({ "type": "Flat", "area": "Baner", "bhk": 2, "budget": "90 lakh" });
        call(store, "save_requirements", wants).await;
        propose(store).await;

        let output = book(store).await;

        assert_eq!(output["booked"]["project_name"], "Fake Lotus Heights");
        assert_eq!(lead(store).await.visits[0].state, VisitState::Booked);
        let contact = "SELECT full_name || ' ' || mobile || ' ' || wants || ' ' ||
            wants_locality || ' ' || wants_flat_type || ' ' || max_cost FROM contacts";
        let expected = "Asha Test +919800000000 Flat Baner 2 9000000";
        assert_eq!(crm.value(contact).await, expected);
        let visit = "SELECT title || ' ' || on_date || ' ' || at_time
            FROM bookings JOIN units USING (unit_id)";
        let expected = "Fake Lotus Heights 2026-12-23 16:30";
        assert_eq!(crm.value(visit).await, expected);
        let subject = crm.value("SELECT subject FROM notices").await;
        assert_eq!(subject, "visit_booked");

        // A later change updates the same contact.
        call(store, "save_contact", json!({ "name": "Asha Renamed" })).await;
        send(store).await;
        assert_eq!(crm.count("contacts").await, 1);
        let name = crm.value("SELECT full_name FROM contacts").await;
        assert_eq!(name, "Asha Renamed");
        assert_eq!(store.queue().await, Ok(vec![]));
    }

    #[tokio::test]
    async fn a_property_sold_in_the_crm_just_before_booking_is_not_booked() {
        let world = world().await;
        let (store, crm) = (&world.store, &world.crm);
        propose(store).await;
        crm.run_sql("UPDATE units SET stage = 'closed' WHERE unit_id = 501")
            .await;

        let output = book(store).await;

        let error = output["error"].as_str().unwrap();
        assert!(error.contains("is now sold out"), "{error}");
        let lead = lead(store).await;
        assert!(lead.visits.is_empty() && lead.alerts.is_empty());
        assert_eq!(crm.count("bookings").await, 0);
        // Our copy knows it now, without waiting for the next sync.
        let flat = project(store, "Fake Lotus Heights").await;
        assert_eq!(flat.units[0].status, Availability::SoldOut);
    }

    #[tokio::test]
    async fn a_property_deleted_in_the_crm_becomes_hidden() {
        let world = world().await;
        let (store, crm) = (&world.store, &world.crm);
        propose(store).await;
        crm.run_sql("DELETE FROM units WHERE unit_id IN (501, 502)")
            .await;

        let output = book(store).await;
        store.sync().await.unwrap();

        let error = output["error"].as_str().unwrap();
        assert!(error.contains("not available any more"), "{error}");
        let court = project(store, "Fake Banyan Court").await;
        assert_eq!(court.units[0].status, Availability::Hidden);
    }

    #[tokio::test]
    async fn crm_down_means_requested_and_later_booked() {
        let world = world().await;
        let (store, crm) = (&world.store, &world.crm);
        propose(store).await;
        crm.set(DOWN);

        let output = book(store).await;

        assert!(output["requested"].is_object() && output["booked"].is_null());
        let status = output["status"].as_str().unwrap();
        assert!(status.contains("NOT booked") && status.contains("team will confirm"));
        let waiting = lead(store).await;
        assert_eq!(waiting.visits[0].state, VisitState::Requested);
        assert_eq!(waiting.alerts[0].reason, "visit_requested");
        let json = lead_json(&waiting, clock());
        assert_eq!(json["booked_visits"], json!([]));
        assert_eq!(json["requested_visits"].as_array().unwrap().len(), 1);

        // The waits get longer, and nothing is lost.
        let mut last = TimeDelta::zero();
        for _ in 0..4 {
            send(store).await;
            let queue = store.queue().await.unwrap();
            assert_eq!(queue.len(), 3); // lead, visit and alert
            assert!(queue.iter().all(|item| !item.failed));
            let error = queue[0].last_error.as_deref().unwrap();
            assert!(error.contains("busy (503)"));
            let next = queue[0].next_try_at.unwrap() - clock();
            assert!(next > last);
            last = next;
            wait(next.num_minutes() + 1);
        }

        crm.set(FINE);
        store.mark_alert_done(1, clock()).await.unwrap();
        send(store).await;

        let booked = lead(store).await;
        assert_eq!(booked.visits[0].state, VisitState::Booked);
        // The alert opens again, so the team can tell the buyer.
        assert_eq!(booked.alerts[0].reason, "visit_booked");
        assert_eq!(booked.alerts[0].done_at, None);
        assert_eq!(store.queue().await, Ok(vec![]));
        for table in ["contacts", "bookings", "notices"] {
            assert_eq!(crm.count(table).await, 1, "{table}");
        }
    }

    #[tokio::test]
    async fn no_duplicates_if_the_crm_saved_a_change_but_its_answer_was_lost() {
        let world = world().await;
        let (store, crm) = (&world.store, &world.crm);
        propose(store).await;
        crm.set(LOSES_ANSWERS);
        assert!(book(store).await["requested"].is_object());

        // The buyer gives a new name while it is unclear if the CRM has the lead.
        call(store, "save_contact", json!({ "name": "Asha Renamed" })).await;
        for round in 0..12 {
            // Every second try works, so each kind of change loses an answer once.
            crm.set(if round % 2 == 0 { LOSES_ANSWERS } else { FINE });
            wait(120);
            store.wake_queue_for_test().await;
            store.send_one_round().await;
        }

        assert_eq!(store.queue().await, Ok(vec![]));
        for table in ["contacts", "bookings", "notices"] {
            assert_eq!(crm.count(table).await, 1, "{table}");
        }
        let name = crm.value("SELECT full_name FROM contacts").await;
        assert_eq!(name, "Asha Renamed");
        assert_eq!(lead(store).await.visits[0].state, VisitState::Booked);
    }

    impl Connector {
        async fn wake_queue_for_test(&self) {
            self.local.wake_queue(None).await.unwrap();
        }

        async fn send_one_round(&self) {
            self.send_waiting(None, None).await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_property_sold_while_the_visit_waits_is_refused() {
        let world = world().await;
        let (store, crm) = (&world.store, &world.crm);
        propose(store).await;
        crm.set(DOWN);
        book(store).await;

        crm.run_sql("UPDATE units SET stage = 'closed' WHERE unit_id = 501")
            .await;
        crm.set(FINE);
        wait(5);
        send(store).await;

        let lead = lead(store).await;
        assert_eq!(lead.visits[0].state, VisitState::Refused);
        assert_eq!(lead.alerts[0].reason, "visit_refused");
        assert_eq!(crm.count("bookings").await, 0);
        assert_eq!(store.queue().await, Ok(vec![]));
    }

    #[tokio::test]
    async fn a_crm_that_starts_later_gets_the_newest_details_once() {
        let dir = temp_dir();
        let store = store_in(&dir).await;
        // Finds a free port, where nothing listens yet.
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        connect(&store, &format!("http://127.0.0.1:{port}/api")).await;
        call(&store, "save_contact", json!({ "name": "First Name" })).await;
        send(&store).await;
        let queue = store.queue().await.unwrap();
        let error = queue[0].last_error.as_deref().unwrap();
        assert_eq!(error, "The CRM can't be reached.");
        call(&store, "save_contact", json!({ "name": "Second Name" })).await;
        assert_eq!(store.queue().await.unwrap().len(), 1);

        let crm = Running::start(&dir, port).await;
        wait(5);
        send(&store).await;

        assert_eq!(crm.count("contacts").await, 1);
        let name = crm.value("SELECT full_name FROM contacts").await;
        assert_eq!(name, "Second Name");
    }

    #[tokio::test]
    async fn a_wrong_or_missing_key_changes_nothing_and_is_never_shown() {
        for key in ["not-the-right-key", ""] {
            let dir = temp_dir();
            let crm = Running::start(&dir, 0).await;
            let store = store_in(&dir).await;
            connect(&store, &crm.url).await;
            let connection = store.connection().await.unwrap();
            let change = match key {
                "" => KeyChange::Remove,
                key => new_key(key),
            };
            store.save_connection(&connection, change).await.unwrap();
            store.sync().await.unwrap();
            call(&store, "save_contact", json!({ "name": "Asha Test" })).await;
            send(&store).await;

            let connection = store.connection().await.unwrap();
            assert!(!connection.sync_ok && connection.last_sync_at.is_none());
            assert!(connection.sync_note.contains("CRM key"));
            assert_eq!(store.all_projects().await, Ok(vec![]));
            // It is sent once the key is right.
            let queue = store.queue().await.unwrap();
            assert!(!queue[0].failed && queue.len() == 1);
            assert_eq!(crm.count("contacts").await, 0);
            let everything = format!("{connection:?} {queue:?}");
            assert!(!everything.contains("not-the-right-key"));

            store
                .save_connection(&connection, new_key(KEY))
                .await
                .unwrap();
            wait(5);
            send(&store).await;
            assert_eq!(crm.count("contacts").await, 1);
        }
    }

    #[tokio::test]
    async fn a_wrong_mapping_fails_and_works_after_it_is_corrected() {
        let world = world().await;
        let (store, crm) = (&world.store, &world.crm);
        let good = store.connection().await.unwrap();
        let mut wrong = good.clone();
        let names = &mut wrong.mapping.names;
        names.insert("lead_name".to_string(), "customer".to_string());
        names.insert("type".to_string(), "no_such_field".to_string());
        store
            .save_connection(&wrong, KeyChange::Keep)
            .await
            .unwrap();

        store.sync().await.unwrap();
        call(store, "save_contact", json!({ "name": "Asha Test" })).await;
        send(store).await;

        // Nothing could be read, so the old copies stay.
        assert!(!store.connection().await.unwrap().sync_ok);
        assert_eq!(store.all_projects().await.unwrap().len(), 7);
        let queue = store.queue().await.unwrap();
        assert!(queue[0].failed);
        let error = queue[0].last_error.as_deref().unwrap();
        assert!(error.contains("Check the field mapping"));
        send(store).await; // failed ones are not sent again by themselves

        store.save_connection(&good, KeyChange::Keep).await.unwrap();
        store.try_again().await.unwrap();
        assert_eq!(store.queue().await, Ok(vec![]));
        assert_eq!(crm.count("contacts").await, 1);
    }

    #[tokio::test]
    async fn built_in_mode_sends_nothing() {
        let dir = temp_dir();
        let crm = Running::start(&dir, 0).await;
        let store = store_in(&dir).await;
        let visit = json!({ "project_name": "Demo Green Heights", "date_words": "tomorrow", "time_words": "4:30" });
        call(
            &store,
            "save_contact",
            json!({ "name": "Asha Test", "phone": "9800000000" }),
        )
        .await;
        call(&store, "propose_site_visit", visit).await;
        for sender in [Sender::Ai, Sender::Buyer] {
            let message = NewMessage {
                sender,
                text: "Test".to_string(),
                sent_at: clock(),
                client_id: None,
                reply_to: None,
                cards: vec![],
            };
            store.add_message(1, &message).await.unwrap();
        }

        assert!(book(&store).await["booked"].is_object());
        store.sync().await.unwrap();
        send(&store).await;

        assert_eq!(lead(&store).await.alerts[0].reason, "visit_booked");
        assert_eq!(store.queue().await, Ok(vec![]));
        assert_eq!(store.projects_are_read_only().await, Ok(false));
        // Connecting later doesn't send old changes, only new ones.
        connect(&store, &crm.url).await;
        send(&store).await;
        assert_eq!(crm.count("contacts").await, 0);
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        use axum::{Router, response::Redirect, routing::any};
        let world = world().await;
        let target = format!("{}/units", world.crm.url);
        let app = Router::new().fallback(any(async move || Redirect::temporary(&target)));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let mut connection = world.store.connection().await.unwrap();
        connection.url = url;

        let result = world
            .store
            .test_connection(&connection, Some(KEY))
            .await
            .unwrap();

        assert_eq!(result, Err(CrmError::Redirect));
    }

    #[tokio::test]
    async fn copies_cannot_be_changed_here() {
        let world = world().await;
        let mut flat = project(&world.store, "Fake Lotus Heights").await;
        flat.area = "Changed".to_string();

        assert!(
            world
                .store
                .save_project(Some(flat.id), &flat)
                .await
                .is_err()
        );
        assert!(world.store.save_project(None, &flat).await.is_err());

        let saved = world.store.save_unit(flat.id, &flat.units[0]).await;
        assert!(saved.is_err());

        let flat = project(&world.store, "Fake Lotus Heights").await;
        assert_eq!(flat.area, "Baner");
    }

    #[test]
    fn waits_double_up_to_an_hour() {
        let seconds = |attempts| wait_after(attempts).num_seconds();
        assert!((30..=33).contains(&seconds(1)));
        assert!((60..=66).contains(&seconds(2)));
        assert!((240..=264).contains(&seconds(4)));
        assert!((3600..=3960).contains(&seconds(500)));
    }

    #[tokio::test]
    async fn a_key_is_saved_encrypted_and_only_for_its_own_server() {
        let dir = temp_dir();
        let store = store_in(&dir).await;
        connect(&store, "http://localhost:4000/api").await;

        let locked = store.local.locked_key().await.unwrap().unwrap();
        let text = String::from_utf8_lossy(&locked);
        assert!(!text.contains(KEY) && !format!("{locked:?}").contains(KEY));
        assert_eq!(store.has_key("http://localhost:4000/v2").await, Ok(true));
        assert_eq!(store.has_key("http://localhost:5000/api").await, Ok(false));
        assert_eq!(store.has_key("https://evil.example.com").await, Ok(false));

        // Without the master key it can't be used, and no other key can be saved.
        let mut without = store.clone();
        without.access.master_key = None;
        let url = "http://localhost:4000/api";
        assert_eq!(without.has_key(url).await, Ok(false));
        let connection = without.connection().await.unwrap();
        let saved = without
            .save_connection(&connection, new_key("another"))
            .await;
        assert!(saved.is_err());
        assert_eq!(store.has_key(url).await, Ok(true));
    }

    #[tokio::test]
    async fn the_old_key_from_env_is_taken_over_once() {
        let dir = temp_dir();
        let store = store_in(&dir).await;
        assert_eq!(store.import_key(KEY).await, Ok(false)); // no CRM address yet
        connect(&store, "http://localhost:4000/api").await;
        let connection = store.connection().await.unwrap();
        store
            .save_connection(&connection, KeyChange::Remove)
            .await
            .unwrap();

        assert_eq!(store.import_key("").await, Ok(false));
        assert_eq!(store.import_key(KEY).await, Ok(true));
        assert_eq!(store.has_key(&connection.url).await, Ok(true));
        assert!(store.connection().await.unwrap().connected);

        store
            .save_connection(&connection, KeyChange::Remove)
            .await
            .unwrap();
        assert_eq!(store.import_key(KEY).await, Ok(false));
        assert_eq!(store.has_key(&connection.url).await, Ok(false));
    }
}
