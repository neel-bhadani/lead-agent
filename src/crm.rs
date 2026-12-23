//! Talks to the builder's own CRM over HTTP, and translates between its field names and
//! ours. Nothing here knows about our database, and nothing here can delete.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use reqwest::redirect::Policy;
use reqwest::{Method, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::FromRow;

use crate::address::{self, PrivateAddress, PublicOnly, check_address};
use crate::projects::{
    Availability, CustomField, Feature, FieldKind, FieldValue, Kind, LAKH, Project, ProjectType,
    Unit, name_units, same,
};
use crate::store::Lead;
use crate::tools::{one_line, split_list};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Far more than a builder's property list needs.
const MAX_ANSWER_BYTES: usize = 5 * 1024 * 1024;

/// How to reach the CRM, and how it names things. The key is not here on purpose: this
/// is saved in the database and shown on the dashboard.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Connection {
    /// False is Built-in mode. The address and mapping are then only remembered.
    pub connected: bool,
    pub url: String,
    pub mapping: Mapping,
    pub last_sync_at: Option<NaiveDateTime>,
    pub sync_ok: bool,
    pub sync_note: String,
}

impl Connection {
    /// Marks which properties belong to the current mode: empty for our own.
    pub fn source(&self) -> &str {
        if self.connected { &self.url } else { "" }
    }
}

/// The CRM's name for each of our fields. A field without a name isn't used.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mapping {
    /// By the `key` of a `Slot`.
    pub names: BTreeMap<String, String>,
    /// If the CRM's prices are in rupees. Otherwise they are in lakh.
    pub rupees: bool,
    /// By the id of the builder's custom field.
    pub features: BTreeMap<u32, String>,
}

/// One line of the mapping form.
pub struct Slot {
    pub group: &'static str,
    pub key: &'static str,
    pub label: &'static str,
    pub needed: bool,
    /// What the fake CRM in this repo calls it.
    pub fake: &'static str,
}

const fn slot(
    group: &'static str,
    key: &'static str,
    label: &'static str,
    needed: bool,
    fake: &'static str,
) -> Slot {
    Slot {
        group,
        key,
        label,
        needed,
        fake,
    }
}

pub const PATHS: &str = "Addresses";
pub const PROPERTIES: &str = "Properties";
pub const LEADS: &str = "Leads";
pub const VISITS: &str = "Site visits";
pub const ALERTS: &str = "Alerts";
pub const GROUPS: [&str; 5] = [PATHS, PROPERTIES, LEADS, VISITS, ALERTS];

pub const SLOTS: [Slot; 34] = [
    slot(PATHS, "properties_path", "Properties", true, "units"),
    slot(PATHS, "leads_path", "Leads", true, "contacts"),
    slot(PATHS, "visits_path", "Site visits", true, "bookings"),
    slot(PATHS, "alerts_path", "Alerts", true, "notices"),
    slot(PROPERTIES, "id", "Id", true, "unit_id"),
    slot(PROPERTIES, "name", "Name", true, "title"),
    slot(PROPERTIES, "type", "Type", true, "category"),
    slot(PROPERTIES, "area", "Area", true, "locality"),
    slot(PROPERTIES, "price", "Price", true, "cost"),
    slot(PROPERTIES, "status", "Status", true, "stage"),
    slot(
        PROPERTIES,
        "available_word",
        "Word for Available",
        true,
        "open",
    ),
    slot(PROPERTIES, "sold_word", "Word for Sold", true, "closed"),
    slot(
        PROPERTIES,
        "hidden_word",
        "Word for Hidden",
        false,
        "blocked",
    ),
    slot(PROPERTIES, "bhk", "BHK", false, "flat_type"),
    slot(PROPERTIES, "size", "Size in sq ft", false, "carpet_sqft"),
    slot(
        PROPERTIES,
        "possession",
        "Possession date",
        false,
        "ready_by",
    ),
    slot(PROPERTIES, "project", "Project name", false, "project_name"),
    slot(
        PROPERTIES,
        "project_type",
        "Project type",
        false,
        "project_kind",
    ),
    slot(PROPERTIES, "units_left", "Units left", false, "units_free"),
    slot(LEADS, "lead_id", "Id", true, "contact_id"),
    slot(LEADS, "lead_name", "Name", true, "full_name"),
    slot(LEADS, "lead_phone", "Phone", true, "mobile"),
    slot(LEADS, "lead_type", "Type", false, "wants"),
    slot(LEADS, "lead_area", "Area", false, "wants_locality"),
    slot(LEADS, "lead_bhk", "BHK", false, "wants_flat_type"),
    slot(LEADS, "lead_budget", "Maximum budget", false, "max_cost"),
    slot(
        LEADS,
        "lead_answers",
        "Answers to your questions",
        false,
        "remarks",
    ),
    slot(VISITS, "visit_lead", "Lead id", true, "contact_id"),
    slot(VISITS, "visit_property", "Property id", true, "unit_id"),
    slot(VISITS, "visit_date", "Date", true, "on_date"),
    slot(VISITS, "visit_time", "Time", true, "at_time"),
    slot(ALERTS, "alert_lead", "Lead id", true, "contact_id"),
    slot(ALERTS, "alert_reason", "Reason", true, "subject"),
    slot(ALERTS, "alert_summary", "Summary", true, "details"),
];

impl Mapping {
    pub fn get(&self, key: &str) -> Option<&str> {
        let name = self.names.get(key)?.trim();
        (!name.is_empty()).then_some(name)
    }

    /// What `item` has for our field `key`, if anything.
    fn read<'a>(&self, item: &'a Value, key: &str) -> Option<&'a Value> {
        item.get(self.get(key)?).filter(|value| !value.is_null())
    }

    fn text(&self, item: &Value, key: &str) -> Option<String> {
        let text = match self.read(item, key)? {
            Value::String(text) => one_line(text),
            Value::Number(number) => number.to_string(),
            _ => return None,
        };
        (!text.is_empty()).then_some(text)
    }
}

/// Why the CRM did not do what we asked. The texts are ours, never the CRM's: its
/// answer could repeat a buyer's details.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CrmError {
    NoKey,
    WrongKey,
    /// The address is one of our own computer or network.
    PrivateAddress,
    /// No connection at all, so it can't have received anything.
    Down,
    /// It may or may not have received the request.
    NoAnswer,
    Busy(u16),
    /// Its own error. It may have saved something before it.
    Broken(u16),
    Redirect,
    NotFound,
    /// 409: it understood the request and says no.
    Refused,
    Rejected(u16),
    Unreadable,
    TooManyPages,
    /// The answer about one property can't be read, or has a status word that we don't
    /// know. Then we can't say if it is available.
    UnclearProperty,
    /// Something of ours is missing, such as the property's id.
    CantBuild,
}

impl std::fmt::Display for CrmError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::NoKey => write!(
                f,
                "There is no CRM key for this address. Type it on the Connection page."
            ),
            Self::WrongKey => write!(f, "The CRM did not accept the key. Check the CRM key."),
            Self::PrivateAddress => write!(f, "{}", address::PRIVATE),
            Self::Down => write!(f, "The CRM can't be reached."),
            Self::NoAnswer => write!(f, "The CRM did not answer in time."),
            Self::Busy(status) => write!(f, "The CRM is busy ({status})."),
            Self::Broken(status) => write!(f, "The CRM had a problem ({status})."),
            Self::Redirect => write!(
                f,
                "The CRM sent us to another address. We never follow that. Enter the final address."
            ),
            Self::NotFound => write!(f, "The CRM doesn't know this address or item (404)."),
            Self::Refused => write!(f, "The CRM refused this (409)."),
            Self::Rejected(status) => write!(
                f,
                "The CRM could not use what we sent ({status}). Check the field mapping."
            ),
            Self::Unreadable => write!(
                f,
                "The CRM's answer could not be read. Check the address and the field mapping."
            ),
            Self::TooManyPages => write!(
                f,
                "The CRM sends its properties in several pages. That is not supported yet."
            ),
            Self::UnclearProperty => write!(
                f,
                "The CRM's answer about this property is not clear. Check the field mapping."
            ),
            Self::CantBuild => write!(f, "The property or lead is not in the CRM."),
        }
    }
}

impl CrmError {
    /// If the same request can work later.
    pub fn is_temporary(&self) -> bool {
        matches!(
            self,
            Self::NoKey
                | Self::WrongKey
                | Self::PrivateAddress
                | Self::Down
                | Self::NoAnswer
                | Self::Busy(_)
                | Self::Broken(_)
                | Self::Redirect
        )
    }

    /// If there was no useful connection. Everything else means that the CRM answered,
    /// but not in a way that we expect.
    pub fn is_unreachable(&self) -> bool {
        matches!(
            self,
            Self::Down | Self::PrivateAddress | Self::NoAnswer | Self::Busy(_) | Self::Broken(_)
        )
    }

    /// If the CRM may have saved the change before this went wrong. Then only exactly
    /// the same request, with the same id, may be sent again.
    pub fn may_have_saved(&self) -> bool {
        matches!(self, Self::NoAnswer | Self::Broken(_) | Self::Unreadable)
    }
}

/// A change to send, with the newest data.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Lead {
        lead: Box<Lead>,
        /// None if the CRM doesn't know the lead yet.
        crm_id: Option<String>,
    },
    Visit {
        visit_id: u32,
        unit_id: u32,
        unit_crm_id: Option<String>,
        lead_crm_id: Option<String>,
        date: NaiveDate,
        time: NaiveTime,
    },
    Alert {
        lead_crm_id: Option<String>,
        reason: String,
        summary: String,
    },
}

impl Change {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Lead { .. } => "lead",
            Self::Visit { .. } => "visit",
            Self::Alert { .. } => "alert",
        }
    }
}

/// One change from the queue.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub id: u32,
    pub lead_id: u32,
    /// The same for every try.
    pub request_id: String,
    /// Set if the CRM may already have received it. Then it must not change.
    pub request: Option<Request>,
    pub attempts: u32,
    pub change: Change,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    /// The parts of the address after the CRM's own one.
    path: Vec<String>,
    /// PATCH instead of POST. There is no other choice, so nothing can be deleted.
    update: bool,
    body: Value,
}

/// A line of the "waiting and failed" list.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct QueueItem {
    pub kind: String,
    pub lead_id: u32,
    pub failed: bool,
    pub attempts: u32,
    pub next_try_at: Option<NaiveDateTime>,
    pub last_error: Option<String>,
    /// False if it is for a CRM address that is not in use now.
    pub current: bool,
}

/// One item from the CRM. For us it is a unit type.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// The CRM's id, as JSON.
    pub id: String,
    name: String,
    /// The project it belongs to, if the CRM says so. Otherwise it is its own project.
    project: Option<String>,
    project_type: Option<ProjectType>,
    area: String,
    possession: Option<NaiveDate>,
    pub unit: Unit,
}

/// A project made from the items of a CRM.
#[derive(Debug, Clone, PartialEq)]
pub struct CrmProject {
    /// The id of its only item, or "project:name|area" for one with a project name.
    pub crm_id: String,
    pub project: Project,
    /// The CRM's id for each unit type in `project`, in the same order.
    pub unit_ids: Vec<String>,
}

/// What a read of the CRM's list gave us.
#[derive(Debug, PartialEq)]
pub struct Listing {
    pub items: Vec<Item>,
    /// Why the others were left out.
    pub skipped: Vec<&'static str>,
}

impl Listing {
    /// For the dashboard, such as "6 unit types in 5 projects read: 4 Available, 1 Sold
    /// out, 1 Hidden."
    pub fn note(&self) -> String {
        let count = |status| {
            let found = self.items.iter().filter(|item| item.unit.status == status);
            format!("{} {}", found.count(), status.name())
        };
        let mut note = format!(
            "{} unit types in {} projects read: {}.",
            self.items.len(),
            self.projects().len(),
            Availability::ALL.map(count).join(", ")
        );
        if let Some(reason) = self.skipped.first() {
            note += &format!(
                " {} left out, for example because {reason}.",
                self.skipped.len()
            );
        }
        note
    }

    /// Puts items with the same project name and area together.
    pub fn projects(&self) -> Vec<CrmProject> {
        let mut found: Vec<CrmProject> = vec![];
        for item in &self.items {
            let crm_id = match &item.project {
                Some(name) => {
                    let key = |text: &str| text.trim().to_lowercase();
                    format!("project:{}|{}", key(name), key(&item.area))
                }
                None => item.id.clone(),
            };
            if let Some(same) = found.iter_mut().find(|project| project.crm_id == crm_id) {
                let project = &mut same.project;
                // Different dates say nothing about the whole project.
                if project.possession_date != item.possession {
                    project.possession_date = None;
                }
                project.active |= item.unit.status != Availability::Hidden;
                project.units.push(item.unit.clone());
                same.unit_ids.push(item.id.clone());
                continue;
            }
            found.push(CrmProject {
                crm_id,
                project: Project {
                    area: item.area.clone(),
                    possession_date: item.possession,
                    active: item.unit.status != Availability::Hidden,
                    units: vec![item.unit.clone()],
                    ..Project::new(item.project.as_ref().unwrap_or(&item.name))
                },
                unit_ids: vec![item.id.clone()],
            });
        }

        // The agent finds a project by its name, so equal names get something extra.
        let names: Vec<String> = found.iter().map(|p| p.project.name.clone()).collect();
        for CrmProject {
            crm_id,
            project,
            unit_ids,
        } in &mut found
        {
            let first = self.items.iter().filter(|item| unit_ids.contains(&item.id));
            project.kind = first
                .clone()
                .find_map(|item| item.project_type)
                .unwrap_or_else(|| ProjectType::of_units(&project.units));
            let equal = names.iter().filter(|name| same(name, &project.name));
            if equal.count() > 1 {
                let extra = id_text(crm_id).filter(|_| *crm_id == unit_ids[0]);
                let extra = extra.unwrap_or_else(|| project.area.clone());
                project.name = format!("{} ({extra})", project.name);
            }
        }
        found
    }
}

/// The HTTP client, with the key of one builder or without a key. It has no `Debug` on
/// purpose, so the key can't be printed by accident.
#[derive(Clone)]
pub struct Crm {
    client: reqwest::Client,
    key: Option<HeaderValue>,
    dev_mode: bool,
}

impl Crm {
    /// `dev_mode` allows a CRM on this computer.
    pub fn new(dev_mode: bool) -> Result<Self, String> {
        Self::with_lookup(dev_mode, address::lookup)
    }

    fn with_lookup(dev_mode: bool, lookup: address::Lookup) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            // Another address could be anybody's, and it would get our key.
            .redirect(Policy::none())
            // Buyers' details go straight to the CRM, not through a proxy from the
            // computer's settings.
            .no_proxy()
            .dns_resolver(PublicOnly { dev_mode, lookup })
            .build()
            .map_err(|_| "The connection to the CRM could not be prepared.")?;
        Ok(Self {
            client,
            key: None,
            dev_mode,
        })
    }

    /// A copy that uses this key.
    pub fn with_key(&self, key: Option<&str>) -> Self {
        Self {
            key: key.and_then(key_header),
            ..self.clone()
        }
    }

    pub fn has_key(&self) -> bool {
        self.key.is_some()
    }

    pub fn dev_mode(&self) -> bool {
        self.dev_mode
    }

    /// Every property in the CRM.
    pub async fn properties(
        &self,
        connection: &Connection,
        fields: &[CustomField],
    ) -> Result<Listing, CrmError> {
        let mapping = &connection.mapping;
        let path = path_of(mapping, "properties_path")?;
        let answer = self
            .call(connection, Method::GET, &path, None, None)
            .await?;
        read_list(&answer, mapping, fields)
    }

    /// One property as it is right now. None if the CRM no longer has it. If its status
    /// is not clear, that is an error and never a guess.
    pub async fn property(
        &self,
        connection: &Connection,
        fields: &[CustomField],
        crm_id: &str,
    ) -> Result<Option<Unit>, CrmError> {
        let mapping = &connection.mapping;
        let list_path = path_of(mapping, "properties_path")?;
        let mut path = list_path.clone();
        path.push(id_text(crm_id).ok_or(CrmError::CantBuild)?);
        let read = |item: &Value| {
            let found =
                read_property(item, mapping, fields).map_err(|_| CrmError::UnclearProperty)?;
            // A wrong path could give us another property.
            if found.id != crm_id || read_status(item, mapping).is_none() {
                return Err(CrmError::UnclearProperty);
            }
            Ok(Some(found.unit))
        };

        let unclear = |error| match error {
            CrmError::Unreadable => CrmError::UnclearProperty,
            other => other,
        };
        match self.call(connection, Method::GET, &path, None, None).await {
            Ok(answer) => read(inner(&answer)),
            // A 404 can also mean that this CRM has no page for one property. Only its
            // list can prove that the property is gone.
            Err(CrmError::NotFound) => {
                let list = self
                    .call(connection, Method::GET, &list_path, None, None)
                    .await
                    .map_err(unclear)?;
                let items = list_items(&list).map_err(unclear)?;
                let is_it = |item: &&Value| {
                    mapping.read(item, "id").and_then(id_json).as_deref() == Some(crm_id)
                };
                items.iter().find(is_it).map_or(Ok(None), read)
            }
            Err(error) => Err(unclear(error)),
        }
    }

    /// Sends a change. For a lead it returns the CRM's id.
    pub async fn send(
        &self,
        connection: &Connection,
        request: &Request,
        request_id: &str,
    ) -> Result<Option<String>, CrmError> {
        let method = if request.update {
            Method::PATCH
        } else {
            Method::POST
        };
        let answer = self
            .call(
                connection,
                method,
                &request.path,
                Some(&request.body),
                Some(request_id),
            )
            .await?;
        let id = connection.mapping.read(inner(&answer), "lead_id");
        Ok(id.and_then(id_json))
    }

    async fn call(
        &self,
        connection: &Connection,
        method: Method,
        path: &[String],
        body: Option<&Value>,
        request_id: Option<&str>,
    ) -> Result<Value, CrmError> {
        let key = self.key.clone().ok_or(CrmError::NoKey)?;
        // Checked again, because it may have been saved while DEV_MODE was on.
        let address =
            check_address(&connection.url, self.dev_mode).map_err(|_| CrmError::PrivateAddress)?;
        let url = join(&address, path).ok_or(CrmError::CantBuild)?;
        let reading = method == Method::GET;
        let mut request = self
            .client
            .request(method, url)
            .header(AUTHORIZATION, key)
            .header("accept", "application/json");
        if let Some(body) = body {
            request = request.json(body);
        }
        if let Some(id) = request_id {
            request = request.header("idempotency-key", id);
        }

        let mut response = request.send().await.map_err(|error| {
            if is_private(&error) {
                CrmError::PrivateAddress
            } else if error.is_connect() {
                CrmError::Down
            } else {
                CrmError::NoAnswer
            }
        })?;
        check_status(response.status())?;

        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| CrmError::NoAnswer)? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > MAX_ANSWER_BYTES {
                return Err(CrmError::Unreadable);
            }
        }
        // Some CRMs answer a change with nothing at all.
        if bytes.is_empty() && !reading {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&bytes).map_err(|_| CrmError::Unreadable)
    }
}

fn check_status(status: StatusCode) -> Result<(), CrmError> {
    match status.as_u16() {
        200..=299 => Ok(()),
        300..=399 => Err(CrmError::Redirect),
        401 | 403 => Err(CrmError::WrongKey),
        404 | 410 => Err(CrmError::NotFound),
        409 => Err(CrmError::Refused),
        status @ (408 | 425 | 429 | 503) => Err(CrmError::Busy(status)),
        status @ 500.. => Err(CrmError::Broken(status)),
        status => Err(CrmError::Rejected(status)),
    }
}

/// None if the key has a character that can't be used in a key.
pub fn key_header(key: &str) -> Option<HeaderValue> {
    let mut key = HeaderValue::from_str(&format!("Bearer {key}")).ok()?;
    key.set_sensitive(true); // hides the value in reqwest's debug output
    Some(key)
}

/// If the connection failed because our own lookup refused the address.
fn is_private(error: &reqwest::Error) -> bool {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(error) = cause {
        if error.is::<PrivateAddress>() {
            return true;
        }
        cause = error.source();
    }
    false
}

/// Adds the parts to the address. Each part is made safe, so an id such as
/// "../contacts" can't lead to another page.
fn join(address: &str, path: &[String]) -> Option<Url> {
    let mut url = Url::parse(address).ok()?;
    if path
        .iter()
        .any(|part| matches!(part.as_str(), "" | "." | ".."))
    {
        return None;
    }
    url.path_segments_mut().ok()?.pop_if_empty().extend(path);
    Some(url)
}

fn path_of(mapping: &Mapping, key: &str) -> Result<Vec<String>, CrmError> {
    let path = mapping.get(key).ok_or(CrmError::CantBuild)?;
    let parts = path.split('/').filter(|part| !part.is_empty());
    Ok(parts.map(str::to_string).collect())
}

/// Ids are numbers in some CRMs and texts in others. We keep them as JSON, so they go
/// back exactly as they came.
fn id_json(id: &Value) -> Option<String> {
    match id {
        Value::Number(_) => Some(id.to_string()),
        Value::String(text) if !text.trim().is_empty() => Some(id.to_string()),
        _ => None,
    }
}

fn id_value(id: &str) -> Value {
    serde_json::from_str(id).unwrap_or_else(|_| json!(id))
}

fn id_text(id: &str) -> Option<String> {
    match id_value(id) {
        Value::String(text) => Some(text),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Many APIs put the real answer in "data".
fn inner(answer: &Value) -> &Value {
    answer.get("data").unwrap_or(answer)
}

/// All items of a list. A list with several pages is an error.
fn list_items(answer: &Value) -> Result<&Vec<Value>, CrmError> {
    let items = [
        Some(answer),
        answer.get("data"),
        answer.get("items"),
        answer.get("results"),
    ]
    .into_iter()
    .flatten()
    .find_map(Value::as_array)
    .ok_or(CrmError::Unreadable)?;
    // With only the first page, all other properties would look deleted.
    let more = |key| {
        answer
            .get(key)
            .is_some_and(|v| !v.is_null() && *v != json!(false))
    };
    if more("next") || more("has_more") || more("next_page_url") {
        return Err(CrmError::TooManyPages);
    }
    Ok(items)
}

/// None if the word for the status is missing or not one that the builder entered.
fn read_status(item: &Value, mapping: &Mapping) -> Option<Availability> {
    let word = mapping.text(item, "status")?;
    [
        ("available_word", Availability::Available),
        ("sold_word", Availability::SoldOut),
        ("hidden_word", Availability::Hidden),
    ]
    .into_iter()
    .find(|(key, _)| mapping.get(key).is_some_and(|known| same(known, &word)))
    .map(|(_, status)| status)
}

fn read_list(
    answer: &Value,
    mapping: &Mapping,
    fields: &[CustomField],
) -> Result<Listing, CrmError> {
    let items = list_items(answer)?;
    let mut listing = Listing {
        items: vec![],
        skipped: vec![],
    };
    for item in items {
        match read_property(item, mapping, fields) {
            Ok(found) => listing.items.push(found),
            Err(reason) => listing.skipped.push(reason),
        }
    }
    // Probably a wrong mapping. Better keep the old copies than hide everything.
    if listing.items.is_empty() && !items.is_empty() {
        return Err(CrmError::Unreadable);
    }
    Ok(listing)
}

/// One property from the CRM. What is optional and can't be read becomes
/// None, which means unknown. We never guess.
fn read_property(
    item: &Value,
    mapping: &Mapping,
    fields: &[CustomField],
) -> Result<Item, &'static str> {
    let id = mapping
        .read(item, "id")
        .and_then(id_json)
        .ok_or("the id is missing")?;
    let kind = mapping
        .text(item, "type")
        .and_then(|text| Kind::from_name(&text))
        .ok_or("the type is not one that this app knows, such as Flat or Shop")?;
    let price = mapping
        .read(item, "price")
        .and_then(|price| rupees(price, mapping.rupees))
        .ok_or("the price can't be read")?;
    // An unknown word must never offer a property that is not for sale.
    let status = read_status(item, mapping).unwrap_or(Availability::Hidden);
    // "2 BHK" and 2 are both fine.
    let bhk = mapping
        .text(item, "bhk")
        .and_then(|text| text.split_whitespace().next()?.parse().ok())
        .filter(|bhk| kind.has_bhk() && (1..=10).contains(bhk));

    let features = fields
        .iter()
        .filter(|field| field.active)
        .filter_map(|field| {
            let name = mapping.features.get(&field.id)?;
            Some(Feature {
                field: field.clone(),
                value: feature_value(field.kind, item.get(name)?)?,
            })
        })
        .collect();

    let short_text = |key: &str| {
        let text = mapping.text(item, key);
        text.filter(|text| text.chars().count() <= 150)
    };
    let mut units = [Unit {
        id: 0, // the database gives the real one
        label: String::new(),
        kind,
        bhk,
        size_sqft: mapping
            .read(item, "size")
            .and_then(number)
            .filter(|size| (1.0..=10_000_000.0).contains(size))
            .map(|size| size as u32),
        price_from: price,
        price_to: None,
        units_left: mapping
            .read(item, "units_left")
            .and_then(number)
            .filter(|count| (0.0..=1_000_000.0).contains(count) && count.fract() == 0.0)
            .map(|count| count as u32),
        status,
        features,
    }];
    name_units(&mut units);
    let [mut unit] = units;
    if unit.units_left == Some(0) && unit.is_available() {
        unit.status = Availability::SoldOut;
    }
    Ok(Item {
        id,
        name: short_text("name").ok_or("the name is missing or too long")?,
        project: short_text("project"),
        project_type: mapping
            .text(item, "project_type")
            .and_then(|text| ProjectType::from_name(&text)),
        area: mapping.text(item, "area").ok_or("the area is missing")?,
        possession: mapping
            .text(item, "possession")
            .and_then(|text| text.get(..10)?.parse().ok()),
        unit,
    })
}

/// A number, or a text such as "88,45,000".
fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.replace([',', ' ', '₹'], "").parse().ok(),
        _ => None,
    }
    .filter(|number| number.is_finite())
}

fn rupees(price: &Value, in_rupees: bool) -> Option<u64> {
    let unit = if in_rupees { 1.0 } else { LAKH as f64 };
    let rupees = number(price)? * unit;
    // From one rupee to 1,000 crore.
    (1.0..=1e10)
        .contains(&rupees)
        .then(|| rupees.round() as u64)
}

fn feature_value(kind: FieldKind, value: &Value) -> Option<FieldValue> {
    match kind {
        FieldKind::Number => number(value).map(FieldValue::Number),
        FieldKind::YesNo => match value {
            Value::Bool(yes) => Some(FieldValue::YesNo(*yes)),
            Value::String(text) if same(text, "yes") => Some(FieldValue::YesNo(true)),
            Value::String(text) if same(text, "no") => Some(FieldValue::YesNo(false)),
            _ => None,
        },
        FieldKind::Text => {
            let text = one_line(value.as_str()?);
            (!text.is_empty()).then_some(FieldValue::Text(text))
        }
        FieldKind::List => {
            let items: Vec<String> = match value {
                Value::String(text) => split_list(text),
                Value::Array(items) => items
                    .iter()
                    .filter_map(|i| i.as_str())
                    .map(one_line)
                    .collect(),
                _ => return None,
            };
            (!items.is_empty()).then_some(FieldValue::List(items))
        }
    }
}

/// Translates a change into the CRM's names. Details we don't have are left out.
pub fn build_request(mapping: &Mapping, change: &Change) -> Result<Request, CrmError> {
    let mut body = Map::new();
    let mut put = |key: &str, value: Option<Value>| {
        if let (Some(name), Some(value)) = (mapping.get(key), value) {
            body.insert(name.to_string(), value);
        }
    };
    let known = |id: &Option<String>| id.as_deref().map(id_value).ok_or(CrmError::CantBuild);

    let mut update = false;
    let mut path;
    match change {
        Change::Lead { lead, crm_id } => {
            path = path_of(mapping, "leads_path")?;
            if let Some(id) = crm_id {
                path.push(id_text(id).ok_or(CrmError::CantBuild)?);
                update = true;
            }
            let wants = &lead.requirements;
            let name = lead.contact.name.as_ref().unwrap_or(&lead.name);
            put("lead_name", Some(json!(name)));
            put("lead_phone", lead.contact.phone.as_ref().map(|v| json!(v)));
            put("lead_type", wants.kind.map(|kind| json!(kind.name())));
            put("lead_area", wants.area.as_ref().map(|v| json!(v)));
            put("lead_bhk", wants.bhk.map(|v| json!(v)));
            let budget = wants.budget.map(|rupees| match mapping.rupees {
                true => json!(rupees),
                // 85 for a whole number of lakh, or 88.45.
                false if rupees.is_multiple_of(LAKH) => json!(rupees / LAKH),
                false => json!(rupees as f64 / LAKH as f64),
            });
            put("lead_budget", budget);
            let answers: Vec<String> = lead
                .answers
                .iter()
                .map(|a| format!("{} {}", a.question, a.answer))
                .collect();
            put(
                "lead_answers",
                (!answers.is_empty()).then(|| json!(answers.join("\n"))),
            );
        }
        Change::Visit {
            unit_crm_id,
            lead_crm_id,
            date,
            time,
            ..
        } => {
            path = path_of(mapping, "visits_path")?;
            put("visit_lead", Some(known(lead_crm_id)?));
            put("visit_property", Some(known(unit_crm_id)?));
            put("visit_date", Some(json!(date.to_string())));
            put("visit_time", Some(json!(time.format("%H:%M").to_string())));
        }
        Change::Alert {
            lead_crm_id,
            reason,
            summary,
        } => {
            path = path_of(mapping, "alerts_path")?;
            put("alert_lead", Some(known(lead_crm_id)?));
            put("alert_reason", Some(json!(reason)));
            put("alert_summary", Some(json!(summary)));
        }
    }
    Ok(Request {
        path,
        update,
        body: Value::Object(body),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapping() -> Mapping {
        Mapping {
            names: SLOTS
                .iter()
                .map(|slot| (slot.key.to_string(), slot.fake.to_string()))
                .collect(),
            rupees: true,
            features: BTreeMap::new(),
        }
    }

    fn unit(id: Value, title: &str) -> Value {
        json!({ "unit_id": id, "title": title, "category": "Flat", "locality": "Baner",
            "cost": "88,45,000", "stage": "open" })
    }

    #[tokio::test]
    async fn a_public_name_with_a_private_address_is_never_contacted() {
        let crm = Crm::with_lookup(false, |_| {
            Box::pin(async { Ok(vec!["169.254.169.254:0".parse().unwrap()]) })
        });
        let crm = crm.unwrap().with_key(Some("fake-key"));
        let mut connection = Connection {
            url: "https://crm.example.com/api".to_string(),
            mapping: mapping(),
            ..Connection::default()
        };

        let answer = crm.properties(&connection, &[]).await;
        assert_eq!(answer, Err(CrmError::PrivateAddress));

        // An address that was saved while DEV_MODE was on.
        connection.url = "http://localhost:4000/api".to_string();
        let answer = crm.properties(&connection, &[]).await;
        assert_eq!(answer, Err(CrmError::PrivateAddress));
    }

    #[test]
    fn an_id_cannot_lead_to_another_address() {
        let path = |id: &str| vec!["units".to_string(), id.to_string()];
        let url = |id| join("https://crm.example.com/api", &path(id)).map(|url| url.to_string());

        assert_eq!(url("A-1").unwrap(), "https://crm.example.com/api/units/A-1");
        let odd = url("../contacts?x=1#y").unwrap();
        assert!(odd.starts_with("https://crm.example.com/api/units/..%2Fcontacts%3Fx=1%23y"));
        assert_eq!(url(".."), None);
        assert_eq!(url(""), None);
    }

    #[test]
    fn lists_are_read_carefully() {
        let read = |answer: Value| read_list(&answer, &mapping(), &[]);

        // Ids may be numbers or texts, and equal names stay apart.
        let units = json!([unit(json!(1), "Same"), unit(json!("B-2"), "same")]);
        let found = read(units.clone()).unwrap().projects();
        assert_eq!(
            (found[0].crm_id.as_str(), found[0].project.name.as_str()),
            ("1", "Same (1)")
        );
        assert_eq!(
            (found[1].crm_id.as_str(), found[1].project.name.as_str()),
            ("\"B-2\"", "same (B-2)")
        );
        assert_eq!(found[0].project.units[0].price_from, 8_845_000);

        // One bad property is left out, but the others are used.
        let mut bad = unit(json!(3), "Bad");
        bad["cost"] = json!("ask us");
        let listing = read(json!({ "items": [units[0], bad] })).unwrap();
        assert_eq!((listing.items.len(), listing.skipped.len()), (1, 1));
        assert!(listing.note().contains("the price can't be read"));

        // If nothing can be read, the mapping is wrong. An empty list is fine.
        assert_eq!(read(json!([bad])), Err(CrmError::Unreadable));
        assert_eq!(
            read(json!({ "message": "hello" })),
            Err(CrmError::Unreadable)
        );
        assert!(read(json!([])).unwrap().items.is_empty());
        let pages = json!({ "data": units, "next": "https://crm.example.com/?page=2" });
        assert_eq!(read(pages), Err(CrmError::TooManyPages));
    }

    #[test]
    fn an_unknown_status_is_hidden() {
        for (stage, expected) in [
            (json!("OPEN"), Availability::Available),
            (json!("closed"), Availability::SoldOut),
            (json!("maybe"), Availability::Hidden),
            (json!(null), Availability::Hidden),
        ] {
            let mut unit = unit(json!(1), "Test");
            unit["stage"] = stage;
            let item = read_property(&unit, &mapping(), &[]).unwrap();
            assert_eq!(item.unit.status, expected);
        }
    }

    #[test]
    fn items_with_a_project_name_become_one_project() {
        let item = |id: i64, category: &str, project: Value, kind: Value, left: Value| {
            let mut unit = unit(json!(id), &format!("Item {id}"));
            unit["category"] = json!(category);
            unit["project_name"] = project;
            unit["project_kind"] = kind;
            unit["units_free"] = left;
            unit
        };
        let town = || json!("Fake River Town");
        let items = json!([
            item(1, "Flat", town(), json!(null), json!(4)),
            item(
                2,
                "Shop",
                json!("fake river town "),
                json!(null),
                json!("0")
            ),
            item(3, "Office", json!(null), json!(null), json!(null)),
            item(
                4,
                "Plot",
                json!("Fake Fields"),
                json!("Industrial"),
                json!(-1)
            ),
        ]);
        let found = read_list(&items, &mapping(), &[]).unwrap().projects();

        assert_eq!(found.len(), 3);
        let town = &found[0];
        assert_eq!(town.crm_id, "project:fake river town|baner");
        assert_eq!(town.unit_ids, ["1", "2"]);
        assert_eq!(town.project.kind, ProjectType::MixedUse); // the CRM didn't say it
        assert_eq!(town.project.units[0].units_left, Some(4));
        assert_eq!(town.project.units[1].status, Availability::SoldOut); // none left
        // Without a project name it is its own project, as before.
        assert_eq!(
            (found[1].crm_id.as_str(), found[1].project.name.as_str()),
            ("3", "Item 3")
        );
        assert_eq!(found[2].project.kind, ProjectType::Industrial);
        assert_eq!(found[2].project.units[0].units_left, None);
    }
}
