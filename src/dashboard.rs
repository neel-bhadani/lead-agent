//! The builder's private page: leads, requirements, visits and alerts.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::CookieJar;
use chrono::{Datelike, NaiveDateTime};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};

use crate::cards::{Card, price_text};
use crate::connector::{ConnectionStore, Connector};
use crate::login_page::{please_log_in, visitor, wrong_csrf};
use crate::projects::{Availability, Project};
use crate::projects_page::choices;
use crate::sales_page::SalePanel;
use crate::settings::Settings;
use crate::sqlite::{Usage, User};
use crate::store::{
    Lead, LeadStore, PropertyList, Sender, SettingsStore, StoreError, Visit, VisitState,
};
use crate::token;
use crate::tools::{VISIT_BOOKED, VISIT_REFUSED, VISIT_REQUESTED, visit_text};
use crate::users::{Access, Role};
use crate::web::{App, CONTACT_FORM, WebModel, colour_file};

const LATEST_LEADS: usize = 5;

// The pages. Askama is like Blade: {{ value }} is always made safe for HTML.

/// What layout.html needs on every page.
#[derive(Serialize)]
pub struct Layout {
    pub brand: String,
    pub initial: char,
    /// The menu item to highlight. React knows it from the address.
    #[serde(skip)]
    pub active: &'static str,
    pub csrf: String,
    pub open_alerts: usize,
    /// The mode that is in use now.
    pub connected: bool,
    /// Who is logged in, and if they may open the owner pages.
    pub user: String,
    pub owner: bool,
    /// The builder's chat link.
    pub slug: String,
    pub switched_off: bool,
}

/// One project in a filter.
#[derive(Serialize)]
pub struct Choice {
    pub id: u32,
    pub name: String,
    pub selected: bool,
}

#[derive(Template)]
#[template(path = "overview.html")]
pub struct OverviewPage {
    pub layout: Layout,
    pub projects: Vec<Choice>,
    /// Added to the links, so the next page has the same filter: "?project=3" or "".
    pub query: String,
    pub new_today: usize,
    pub upcoming_visits: usize,
    pub visits_to_check: usize,
    pub other_list_visits: usize,
    /// Changes that are not in the CRM yet.
    pub waiting: usize,
    pub failed: usize,
    pub usage: Usage,
    pub warnings: Vec<String>,
    pub latest: Vec<LeadRow>,
}

#[derive(Template)]
#[template(path = "leads.html")]
pub struct LeadsPage {
    pub layout: Layout,
    pub filters: Filters,
    pub projects: Vec<Choice>,
    pub statuses: [Status; 5],
    pub areas: Vec<String>,
    pub bhks: Vec<String>,
    pub total: usize,
    pub leads: Vec<LeadRow>,
}

#[derive(Template, Serialize)]
#[template(path = "lead.html")]
pub struct LeadPage {
    #[serde(skip)]
    pub layout: Layout,
    pub lead: LeadRow,
    /// The projects the buyer asked about, visited or bought in.
    pub projects: Vec<String>,
    pub sale: SalePanel,
    /// Set if the buyer came back through another campaign.
    pub latest_campaign: Option<String>,
    pub first_seen: String,
    /// Every question of the builder, with the answer if there is one.
    pub answers: Vec<(String, Option<String>)>,
    pub pending: Option<String>,
    pub visits: Vec<VisitRow>,
    pub alerts: Vec<AlertRow>,
    pub messages: Vec<MessageRow>,
}

#[derive(Template)]
#[template(path = "visits.html")]
pub struct VisitsPage {
    pub layout: Layout,
    pub projects: Vec<Choice>,
    pub visits_to_check: usize,
    pub upcoming: Vec<VisitRow>,
    /// Also upcoming, but for a property in the list of the other mode.
    pub other_list: Vec<VisitRow>,
    pub past: Vec<VisitRow>,
}

#[derive(Template)]
#[template(path = "alerts.html")]
pub struct AlertsPage {
    pub layout: Layout,
    pub open: Vec<AlertRow>,
    pub done: Vec<AlertRow>,
}

#[derive(Template)]
#[template(path = "missing.html")]
pub struct MissingPage {
    pub layout: Layout,
}

#[derive(Template)]
#[template(path = "owners_only.html")]
struct OwnersOnlyPage {
    layout: Layout,
}

// Rows with everything already turned into text.

#[derive(Clone, Copy, PartialEq)]
pub enum Status {
    NeedsAttention,
    Sold,
    VisitBooked,
    Interested,
    New,
}

impl Status {
    const ALL: [Self; 5] = [
        Self::NeedsAttention,
        Self::Sold,
        Self::VisitBooked,
        Self::Interested,
        Self::New,
    ];

    /// The first one that fits, so the most urgent wins.
    fn of(lead: &Lead, now: NaiveDateTime) -> Self {
        let wants = &lead.requirements;
        if lead
            .alerts
            .iter()
            .any(|a| a.done_at.is_none() && a.reason != VISIT_BOOKED)
        {
            Self::NeedsAttention
        } else if lead.sold {
            Self::Sold
        } else if lead
            .visits
            .iter()
            .any(|v| v.state == VisitState::Booked && v.date.and_time(v.time) >= now)
        {
            Self::VisitBooked
        } else if wants.kind.is_some()
            || wants.area.is_some()
            || wants.bhk.is_some()
            || wants.budget.is_some()
        {
            Self::Interested
        } else {
            Self::New
        }
    }

    /// Used in the address bar and as a CSS class.
    pub fn key(&self) -> &'static str {
        match self {
            Self::NeedsAttention => "attention",
            Self::Sold => "sold",
            Self::VisitBooked => "booked",
            Self::Interested => "interested",
            Self::New => "new",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::NeedsAttention => "Needs attention",
            Self::Sold => "Sold",
            Self::VisitBooked => "Visit booked",
            Self::Interested => "Interested",
            Self::New => "New",
        }
    }
}

/// The API sends both: the key for the filter and the label to show.
impl Serialize for Status {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut status = serializer.serialize_struct("Status", 2)?;
        status.serialize_field("key", self.key())?;
        status.serialize_field("label", self.label())?;
        status.end()
    }
}

#[derive(Serialize)]
pub struct LeadRow {
    pub id: u32,
    pub name: String,
    pub phone: Option<String>,
    pub kind: String,
    pub area: String,
    pub bhk: String,
    pub budget: String,
    pub status: Status,
    pub last_message: String,
    /// The campaign that brought the lead, or "Direct".
    pub campaign: String,
    pub demo: bool,
}

impl LeadRow {
    fn new(lead: &Lead, now: NaiveDateTime) -> Self {
        let wants = &lead.requirements;
        let or_dash = |value: Option<String>| value.unwrap_or("–".to_string());
        Self {
            id: lead.id,
            name: display_name(lead),
            phone: lead.contact.phone.clone(),
            kind: or_dash(wants.kind.map(|kind| kind.name().to_string())),
            area: or_dash(wants.area.clone()),
            bhk: or_dash(wants.bhk.map(|n| n.to_string())),
            budget: or_dash(wants.budget.map(price_text)),
            status: Status::of(lead, now),
            last_message: or_dash(lead.last_message_at.map(|at| when(at, now))),
            campaign: lead.origin.campaign.clone().unwrap_or("Direct".to_string()),
            demo: lead.origin.demo,
        }
    }
}

#[derive(Serialize)]
pub struct VisitRow {
    pub lead_id: u32,
    pub name: String,
    pub phone: Option<String>,
    pub project_name: String,
    pub unit: String,
    pub starts_at: NaiveDateTime,
    pub date: String,
    pub time: String,
    pub past: bool,
    /// Set if the visit is still to come but the property is Sold or Hidden now.
    pub problem: Option<&'static str>,
    /// Set if the property is not in the list of today's mode. Then nobody here knows if
    /// it is still for sale.
    pub other_list: Option<&'static str>,
    /// Set if the visit is not booked in the builder's CRM.
    pub not_booked: Option<&'static str>,
    pub refused: bool,
}

fn visit_rows(lead: &Lead, now: NaiveDateTime) -> Vec<VisitRow> {
    lead.visits
        .iter()
        .map(|visit| {
            let starts_at = visit.date.and_time(visit.time);
            VisitRow {
                lead_id: lead.id,
                name: display_name(lead),
                phone: lead.contact.phone.clone(),
                project_name: visit.project_name.clone(),
                unit: visit.unit.clone(),
                starts_at,
                date: visit.date.format("%a, %-d %b %Y").to_string(),
                time: visit.time.format("%H:%M").to_string(),
                past: starts_at < now,
                problem: visit
                    .problem()
                    .filter(|_| starts_at >= now && visit.state != VisitState::Refused)
                    .map(|status| status.name()),
                other_list: other_list(visit),
                refused: visit.state == VisitState::Refused,
                not_booked: match visit.state {
                    VisitState::Booked => None,
                    VisitState::Requested => Some("Requested, not booked yet"),
                    VisitState::Refused => Some("Not accepted by the CRM"),
                },
            }
        })
        .collect()
}

fn other_list(visit: &Visit) -> Option<&'static str> {
    match (visit.list, visit.status) {
        (PropertyList::Current, _) => None,
        // The builder's own list only changes by hand, so what it says is still true.
        (PropertyList::BuiltIn, Availability::Available) => Some("Built-in project"),
        (PropertyList::BuiltIn, Availability::SoldOut) => {
            Some("Built-in project, marked Sold out there")
        }
        (PropertyList::BuiltIn, Availability::Hidden) => {
            Some("Built-in project, marked Hidden there")
        }
        // Copied some time ago, so its status may be wrong.
        (PropertyList::OtherCrm, _) => Some("From a CRM that is not connected now"),
    }
}

/// How many upcoming visits are for a property in the list of the other mode.
fn other_list_visits(leads: &[Lead], now: NaiveDateTime) -> usize {
    leads
        .iter()
        .flat_map(|lead| visit_rows(lead, now))
        .filter(|visit| !visit.past && !visit.refused && visit.other_list.is_some())
        .count()
}

/// How many upcoming visits are for a property that is no longer available.
fn visits_to_check(leads: &[Lead], now: NaiveDateTime) -> usize {
    leads
        .iter()
        .flat_map(|lead| visit_rows(lead, now))
        .filter(|visit| visit.problem.is_some())
        .count()
}

/// The builder's questions of today first, then answers to questions that were
/// changed or removed later.
fn answer_rows(lead: &Lead, questions: &[String]) -> Vec<(String, Option<String>)> {
    let find = |question: &String| lead.answers.iter().find(|a| a.question == *question);
    let current = questions
        .iter()
        .map(|question| (question.clone(), find(question).map(|a| a.answer.clone())));
    let old = lead
        .answers
        .iter()
        .filter(|a| !questions.contains(&a.question))
        .map(|a| (a.question.clone(), Some(a.answer.clone())));
    current.chain(old).collect()
}

#[derive(Serialize)]
pub struct AlertRow {
    pub id: u32,
    pub lead_id: u32,
    pub name: String,
    pub phone: Option<String>,
    pub reason: String,
    pub summary: String,
    pub created_at: NaiveDateTime,
    pub time: String,
    pub done: Option<String>,
}

fn alert_rows(lead: &Lead, now: NaiveDateTime) -> Vec<AlertRow> {
    lead.alerts
        .iter()
        .map(|alert| AlertRow {
            id: alert.id,
            lead_id: lead.id,
            name: display_name(lead),
            phone: lead.contact.phone.clone(),
            reason: reason_text(&alert.reason).to_string(),
            summary: alert.summary.clone(),
            created_at: alert.created_at,
            time: when(alert.created_at, now),
            done: alert.done_at.map(|at| when(at, now)),
        })
        .collect()
}

#[derive(Serialize)]
pub struct MessageRow {
    pub from_ai: bool,
    pub text: String,
    pub time: String,
    pub cards: Vec<String>,
}

fn display_name(lead: &Lead) -> String {
    lead.contact.name.clone().unwrap_or(lead.name.clone())
}

fn reason_text(reason: &str) -> &str {
    match reason {
        VISIT_BOOKED => "Visit booked",
        VISIT_REQUESTED => "Visit requested, please confirm it",
        VISIT_REFUSED => "Visit not accepted by the CRM, please contact the buyer",
        CONTACT_FORM => "Filled in the contact form, because the monthly chat limit is reached",
        "wants_person" => "Wants to talk to a person",
        "negotiate_price" => "Wants to negotiate the price",
        "upset" => "Buyer is upset",
        "loan_question" => "Loan question",
        "legal_question" => "Legal question",
        "change_visit" => "Wants to change a visit",
        "other_question" => "Has a question",
        other => other,
    }
}

pub fn when(at: NaiveDateTime, now: NaiveDateTime) -> String {
    let format = if at.date() == now.date() {
        "Today, %H:%M"
    } else if at.year() == now.year() {
        "%-d %b, %H:%M"
    } else {
        "%-d %b %Y, %H:%M"
    };
    at.format(format).to_string()
}

/// The search and filters. They are in the address, so refreshing keeps them.
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Filters {
    q: String,
    status: String,
    area: String,
    bhk: String,
    project: String,
}

impl Filters {
    fn active(&self) -> bool {
        [&self.q, &self.status, &self.area, &self.bhk, &self.project]
            .iter()
            .any(|value| !value.trim().is_empty())
    }

    fn matches(&self, row: &LeadRow) -> bool {
        (self.status.is_empty() || self.status == row.status.key())
            && (self.bhk.is_empty() || self.bhk == row.bhk)
            && (self.area.is_empty() || self.area.to_lowercase() == row.area.to_lowercase())
            && self.found_in(row)
    }

    /// Looks in the name, area and phone. "98000 00" also finds +919800000000.
    fn found_in(&self, row: &LeadRow) -> bool {
        let q = self.q.trim().to_lowercase();
        let compact: String = q
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .collect();
        let phone = row.phone.as_deref().unwrap_or_default();
        row.name.to_lowercase().contains(&q)
            || row.area.to_lowercase().contains(&q)
            || (!compact.is_empty() && phone.contains(&compact))
    }
}

/// `?project=3` in the address shows only what belongs to that project.
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ProjectFilter {
    pub project: String,
}

/// `?saved=true` in the address shows "Saved" after a form was sent.
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Saved {
    pub saved: bool,
}

/// Turns a template into a response.
pub fn page(status: StatusCode, template: impl Template) -> Response {
    match template.render() {
        Ok(html) => (status, Html(html)).into_response(),
        Err(error) => problem(&error),
    }
}

pub fn problem(error: &dyn std::error::Error) -> Response {
    eprintln!("A page could not be shown. {error}");
    let message = "Sorry, this page is not working right now. Please try again.";
    (StatusCode::INTERNAL_SERVER_ERROR, message).into_response()
}

/// A person of a builder who is logged in, with that builder's own store.
pub struct Login {
    pub user: User,
    pub csrf: String,
    pub store: Connector,
}

/// Why a dashboard page or API route does not open.
pub enum Denied {
    NotLoggedIn,
    /// A starting password must be changed first.
    MustChange,
    /// A platform admin has no builder, so there is nothing to open here.
    IsAdmin,
    OwnersOnly(Box<Login>),
    Problem(StoreError),
}

/// The only place that decides which builder a dashboard page or API route belongs to. It
/// uses nothing but the logged-in user: never the address or a form.
pub async fn who<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
    role: Role,
) -> Result<Login, Denied> {
    let visitor = match visitor(&app.database, cookies, (app.clock)()).await {
        Ok(Some(visitor)) => visitor,
        Ok(None) => return Err(Denied::NotLoggedIn),
        Err(error) => return Err(Denied::Problem(error)),
    };
    if visitor.user.must_change {
        return Err(Denied::MustChange);
    }
    let Some(builder_id) = visitor.user.builder_id else {
        return Err(Denied::IsAdmin);
    };
    let login = Login {
        user: visitor.user,
        csrf: visitor.csrf,
        store: app.site(builder_id).chat.store.clone(),
    };
    match login.user.role < role {
        true => Err(Denied::OwnersOnly(Box::new(login))),
        false => Ok(login),
    }
}

/// The same for a page. If the visitor may not see it, the Err is what to show.
pub async fn login<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
    role: Role,
) -> Result<Login, Box<Response>> {
    let denied = match who(app, cookies, role).await {
        Ok(login) => return Ok(login),
        Err(denied) => denied,
    };
    Err(Box::new(match denied {
        Denied::NotLoggedIn => please_log_in(app),
        Denied::MustChange => Redirect::to("/password").into_response(),
        Denied::IsAdmin => Redirect::to("/admin").into_response(),
        Denied::OwnersOnly(login) => match load(app, *login, "").await {
            Ok(start) => {
                let layout = start.layout;
                page(StatusCode::FORBIDDEN, OwnersOnlyPage { layout })
            }
            Err(error) => problem(&error),
        },
        Denied::Problem(error) => problem(&error),
    }))
}

/// The React page for an address that has one, after the same login check as before. None
/// if React is not built, and then the old page is shown.
async fn react_page<M: WebModel>(app: &App<M>, cookies: &CookieJar) -> Option<Response> {
    let react = app.frontend.page(StatusCode::OK)?;
    Some(match login(app, cookies, Role::Staff).await {
        Ok(_) => react,
        Err(response) => *response,
    })
}

/// What every page starts with, once we know who the visitor is.
pub struct Start {
    pub layout: Layout,
    pub settings: Settings,
    pub store: Connector,
    pub user: User,
    leads: Vec<Lead>,
    /// The projects of today's mode that this person may see.
    pub projects: Vec<Project>,
    pub access: Access,
    pub now: NaiveDateTime,
}

impl Start {
    /// If this person only sees chosen projects.
    pub fn is_limited(&self) -> bool {
        self.access != Access::All
    }

    /// Leaves only what belongs to this project.
    pub fn only_project(&mut self, id: u32) {
        limit(&mut self.leads, &Access::Only(BTreeSet::from([id])));
    }

    /// The same for a filter in the address. Returns the project, if there is such a one.
    pub fn filter(&mut self, project: &str) -> Option<u32> {
        let found = self.projects.iter().find(|p| p.id.to_string() == project);
        let id = found.map(|project| project.id)?;
        self.only_project(id);
        Some(id)
    }

    /// The newest lead first.
    pub fn lead_rows(&self) -> Vec<LeadRow> {
        let leads = self.leads.iter().rev();
        leads.map(|lead| LeadRow::new(lead, self.now)).collect()
    }

    /// The latest visit first.
    pub fn visit_rows(&self) -> Vec<VisitRow> {
        let leads = self.leads.iter();
        let mut rows: Vec<_> = leads.flat_map(|lead| visit_rows(lead, self.now)).collect();
        rows.sort_by_key(|visit| Reverse(visit.starts_at));
        rows
    }

    /// Open alerts first, then the newest first.
    pub fn alert_rows(&self) -> Vec<AlertRow> {
        let leads = self.leads.iter();
        sorted_alerts(leads.flat_map(|lead| alert_rows(lead, self.now)).collect())
    }
}

/// Takes out every lead that has nothing to do with these projects, and from the others the
/// visits and alerts for other projects.
fn limit(leads: &mut Vec<Lead>, access: &Access) {
    if *access == Access::All {
        return;
    }
    for lead in leads.iter_mut() {
        lead.projects.retain(|id| access.allows(*id));
        lead.visits.retain(|visit| access.allows(visit.project_id));
        lead.alerts
            .retain(|alert| alert.project_id.is_none_or(|id| access.allows(id)));
        lead.pending = lead
            .pending
            .take()
            .filter(|pending| access.allows(pending.visit.project_id));
    }
    leads.retain(|lead| !lead.projects.is_empty());
}

/// Checks the login and loads the leads. `role` is who may open the page. If that
/// fails, the Err is the page to show.
pub async fn start<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
    role: Role,
    active: &'static str,
) -> Result<Start, Box<Response>> {
    let login = login(app, cookies, role).await?;
    let start = load(app, login, active).await;
    start.map_err(|error| Box::new(problem(&error)))
}

/// Everything that this person may see, and nothing else. Pages and API routes take their
/// data only from here.
pub async fn load<M: WebModel>(
    app: &App<M>,
    login: Login,
    active: &'static str,
) -> Result<Start, StoreError> {
    let Login { user, csrf, store } = login;
    let builder = app
        .database
        .builder_by_id(store.local().builder_id())
        .await?;
    let builder = builder.ok_or(StoreError("a builder is missing".to_string()))?;
    let settings = store.settings().await?;
    let mut leads = store.all_leads().await?;
    let connected = store.connection().await?.connected;
    let mut projects = store.all_projects().await?;
    let access = store.local().access_of(&user).await?;
    let campaigns = store.local().campaigns().await?;
    // The only place that limits what sales staff see. Every page gets its data from here.
    projects.retain(|project| access.allows(project.id));
    limit(&mut leads, &access);
    if access != Access::All {
        let seen = |name: &String| {
            let mut campaigns = campaigns.iter().filter(|c| c.name == *name);
            campaigns.any(|c| c.project_id.is_some_and(|id| access.allows(id)))
        };
        for lead in &mut leads {
            for name in [&mut lead.origin.campaign, &mut lead.origin.latest_campaign] {
                if name.as_ref().is_some_and(|name| !seen(name)) {
                    *name = Some("Another campaign".to_string());
                }
            }
        }
    }
    // By the day they came. Demo leads are made later than the dates they have.
    leads.sort_by_key(|lead| (lead.created_at, lead.id));
    let open_alerts = leads
        .iter()
        .flat_map(|lead| &lead.alerts)
        .filter(|alert| alert.done_at.is_none())
        .count();
    Ok(Start {
        layout: Layout {
            brand: settings.builder_name.clone(),
            initial: settings.initial(),
            active,
            csrf,
            open_alerts,
            connected,
            user: user.name.clone(),
            owner: user.role == Role::Owner,
            slug: builder.slug,
            switched_off: !builder.active,
        },
        settings,
        store,
        user,
        leads,
        projects,
        access,
        now: (app.clock)(),
    })
}

/// The main colour of the logged-in user's builder.
pub async fn brand_css<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
) -> Response {
    let login = match login(&app, &cookies, Role::Staff).await {
        Ok(login) => login,
        Err(response) => return *response,
    };
    match login.store.settings().await {
        Ok(settings) => colour_file(&settings),
        Err(error) => problem(&error),
    }
}

pub async fn overview<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Query(query): Query<ProjectFilter>,
) -> Response {
    if let Some(page) = react_page(&app, &cookies).await {
        return page;
    }
    let start = match start(&app, &cookies, Role::Staff, "overview").await {
        Ok(start) => start,
        Err(response) => return *response,
    };
    match prepare_overview(start, &query.project).await {
        Ok(template) => page(StatusCode::OK, template),
        Err(error) => problem(&error),
    }
}

// Each prepare_ function makes one page's data, for the old template and for the API.

pub async fn prepare_overview(mut start: Start, project: &str) -> Result<OverviewPage, StoreError> {
    let project = start.filter(project);
    let Start {
        layout,
        leads,
        now,
        store,
        projects,
        ..
    } = start;
    let created_today = |lead: &&Lead| lead.created_at.is_some_and(|at| at.date() == now.date());
    let queue = store.queue().await?;
    let usage = store.local().usage(now).await?;
    let queued = |failed| {
        let items = queue.iter().filter(|item| item.current);
        items.filter(|item| item.failed == failed).count()
    };
    Ok(OverviewPage {
        layout,
        projects: choices(&projects, project),
        query: project.map_or(String::new(), |id| format!("?project={id}")),
        waiting: queued(false),
        failed: queued(true),
        warnings: usage.warnings(),
        usage,
        visits_to_check: visits_to_check(&leads, now),
        other_list_visits: other_list_visits(&leads, now),
        new_today: leads.iter().filter(created_today).count(),
        upcoming_visits: leads
            .iter()
            .flat_map(|lead| visit_rows(lead, now))
            .filter(|visit| !visit.past && !visit.refused)
            .count(),
        latest: leads
            .iter()
            .rev()
            .take(LATEST_LEADS)
            .map(|lead| LeadRow::new(lead, now))
            .collect(),
    })
}

pub async fn leads<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Query(filters): Query<Filters>,
) -> Response {
    if let Some(page) = react_page(&app, &cookies).await {
        return page;
    }
    match start(&app, &cookies, Role::Staff, "leads").await {
        Ok(start) => page(StatusCode::OK, prepare_leads(start, filters)),
        Err(response) => *response,
    }
}

pub fn prepare_leads(mut start: Start, filters: Filters) -> LeadsPage {
    let total = start.leads.len();
    let project = start.filter(&filters.project);
    let Start {
        layout,
        leads,
        now,
        projects,
        ..
    } = start;
    // Sets keep each choice once and in order. The key ignores letter case.
    let areas: BTreeMap<String, String> = leads
        .iter()
        .filter_map(|lead| lead.requirements.area.clone())
        .map(|area| (area.to_lowercase(), area))
        .collect();
    let bhks: BTreeSet<u8> = leads.iter().filter_map(|l| l.requirements.bhk).collect();

    LeadsPage {
        layout,
        projects: choices(&projects, project),
        statuses: Status::ALL,
        areas: areas.into_values().collect(),
        bhks: bhks.into_iter().map(|n| n.to_string()).collect(),
        total,
        // The newest lead first.
        leads: leads
            .iter()
            .rev()
            .map(|lead| LeadRow::new(lead, now))
            .filter(|row| filters.matches(row))
            .collect(),
        filters,
    }
}

pub async fn lead<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
) -> Response {
    if let Some(page) = react_page(&app, &cookies).await {
        return page;
    }
    let start = match start(&app, &cookies, Role::Staff, "leads").await {
        Ok(start) => start,
        Err(response) => return *response,
    };
    match prepare_lead(start, id).await {
        Ok(Ok(template)) => page(StatusCode::OK, *template),
        Ok(Err(layout)) => page(StatusCode::NOT_FOUND, MissingPage { layout }),
        Err(error) => problem(&error),
    }
}

/// The page of one lead. The inner Err is for a lead that this person can't see or that
/// doesn't exist. It has what a "Not found" page needs.
pub async fn prepare_lead(
    start: Start,
    id: u32,
) -> Result<Result<Box<LeadPage>, Layout>, StoreError> {
    let Start {
        layout,
        settings,
        leads,
        now,
        store,
        projects,
        access,
        ..
    } = start;
    let Some(lead) = leads.iter().find(|lead| lead.id == id) else {
        return Ok(Err(layout));
    };
    let messages = store.recent_messages(id, u32::MAX).await?;
    let sales = store.local().sales(Some(id), None).await?;
    Ok(Ok(Box::new(LeadPage {
        projects: projects
            .iter()
            .filter(|project| lead.projects.contains(&project.id))
            .map(|project| project.name.clone())
            .collect(),
        sale: SalePanel::new(
            lead,
            &projects,
            sales,
            &access,
            layout.connected,
            now.date(),
        ),
        layout,
        latest_campaign: lead
            .origin
            .latest_campaign
            .clone()
            .filter(|_| lead.origin.latest_campaign != lead.origin.campaign),
        lead: LeadRow::new(lead, now),
        first_seen: lead
            .created_at
            .map_or("Unknown".to_string(), |at| when(at, now)),
        answers: answer_rows(lead, &settings.buyer_questions),
        pending: lead.pending_visit(now).map(|p| visit_text(&p.visit)),
        visits: visit_rows(lead, now),
        alerts: sorted_alerts(alert_rows(lead, now)),
        messages: messages
            .into_iter()
            .map(|saved| MessageRow {
                from_ai: saved.message.sender == Sender::Ai,
                text: saved.message.text,
                time: when(saved.message.sent_at, now),
                cards: saved.message.cards.iter().map(Card::to_string).collect(),
            })
            .collect(),
    })))
}

/// Open alerts first, and the newest first within each group.
fn sorted_alerts(mut alerts: Vec<AlertRow>) -> Vec<AlertRow> {
    alerts.sort_by_key(|alert| (alert.done.is_some(), Reverse((alert.created_at, alert.id))));
    alerts
}

pub async fn visits<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Query(query): Query<ProjectFilter>,
) -> Response {
    if let Some(page) = react_page(&app, &cookies).await {
        return page;
    }
    match start(&app, &cookies, Role::Staff, "visits").await {
        Ok(start) => page(StatusCode::OK, prepare_visits(start, &query.project)),
        Err(response) => *response,
    }
}

pub fn prepare_visits(mut start: Start, project: &str) -> VisitsPage {
    let project = start.filter(project);
    let Start {
        layout,
        leads,
        now,
        projects,
        ..
    } = start;
    let (mut past, mut upcoming): (Vec<_>, Vec<_>) = leads
        .iter()
        .flat_map(|lead| visit_rows(lead, now))
        .partition(|visit| visit.past);
    upcoming.sort_by_key(|visit| visit.starts_at);
    past.sort_by_key(|visit| Reverse(visit.starts_at));
    let (other_list, upcoming) = upcoming
        .into_iter()
        .partition(|visit| visit.other_list.is_some());
    VisitsPage {
        layout,
        projects: choices(&projects, project),
        visits_to_check: visits_to_check(&leads, now),
        upcoming,
        other_list,
        past,
    }
}

pub async fn alerts<M: WebModel>(State(app): State<Arc<App<M>>>, cookies: CookieJar) -> Response {
    if let Some(page) = react_page(&app, &cookies).await {
        return page;
    }
    match start(&app, &cookies, Role::Staff, "alerts").await {
        Ok(start) => page(StatusCode::OK, prepare_alerts(start)),
        Err(response) => *response,
    }
}

pub fn prepare_alerts(start: Start) -> AlertsPage {
    let (done, open) = start
        .alert_rows()
        .into_iter()
        .partition(|alert| alert.done.is_some());
    AlertsPage {
        layout: start.layout,
        open,
        done,
    }
}

#[derive(Deserialize)]
pub struct DoneForm {
    csrf: String,
    /// Set when the button was on a lead's page, to go back there.
    lead: Option<u32>,
}

pub async fn alert_done<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Form(form): Form<DoneForm>,
) -> Response {
    let login = match check_form(&app, &cookies, Role::Staff, &form.csrf).await {
        Ok(login) => login,
        Err(response) => return *response,
    };
    match (mark_done(&app, login, id).await, form.lead) {
        (Err(error), _) => problem(&error),
        (Ok(true), Some(lead)) => Redirect::to(&format!("/dashboard/leads/{lead}")).into_response(),
        (Ok(_), _) => Redirect::to("/dashboard/alerts").into_response(),
    }
}

/// Marks an alert as done. False if this person can't see such an alert.
pub async fn mark_done<M: WebModel>(
    app: &App<M>,
    login: Login,
    id: u32,
) -> Result<bool, StoreError> {
    let start = load(app, login, "alerts").await?;
    let mut alerts = start.leads.iter().flat_map(|lead| &lead.alerts);
    if !alerts.any(|alert| alert.id == id) {
        return Ok(false);
    }
    start.store.mark_alert_done(id, start.now).await?;
    Ok(true)
}

/// Every dashboard form must come from a logged-in browser with this role, and carry
/// its token.
pub async fn check_form<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
    role: Role,
    csrf: &str,
) -> Result<Login, Box<Response>> {
    let login = login(app, cookies, role).await?;
    // The same check as on the login page, with the visitor's own token.
    if token::hash(&login.csrf) != token::hash(csrf) {
        return Err(Box::new(wrong_csrf()));
    }
    Ok(login)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Alert, Contact, Origin, Requirements, Visit};

    fn now() -> NaiveDateTime {
        "2026-12-22T14:30:00".parse().unwrap()
    }

    fn lead() -> Lead {
        Lead {
            id: 5,
            name: "Web visitor 5".to_string(),
            contact: Contact {
                name: Some("Asha Test".to_string()),
                phone: Some("+919800000000".to_string()),
            },
            requirements: Requirements {
                kind: None,
                area: Some("Baner".to_string()),
                bhk: Some(2),
                budget: None,
            },
            answers: vec![],
            visits: vec![],
            pending: None,
            alerts: vec![],
            created_at: Some(now()),
            last_message_at: None,
            origin: Origin::default(),
            sold: false,
            projects: vec![],
        }
    }

    fn alert(id: u32, reason: &str, done: bool) -> Alert {
        Alert {
            id,
            reason: reason.to_string(),
            summary: "Test".to_string(),
            created_at: now(),
            done_at: done.then(now),
            project_id: None,
        }
    }

    #[test]
    fn the_status_is_the_most_urgent_one() {
        let status = |lead: &Lead| Status::of(lead, now()).key();
        let mut lead = lead();
        assert_eq!(status(&lead), "interested");

        let time = "14:00:00".parse().unwrap();
        let date = "2026-12-22".parse().unwrap(); // half an hour ago
        lead.visits.push(Visit {
            project_id: 1,
            state: VisitState::Booked,
            unit: "2 BHK Flat".to_string(),
            unit_id: 1,
            status: Availability::Available,
            list: PropertyList::Current,
            project_name: "Demo Lake View".to_string(),
            date,
            time,
        });
        assert_eq!(status(&lead), "interested");
        lead.visits[0].date = "2026-12-23".parse().unwrap();
        lead.alerts.push(alert(1, VISIT_BOOKED, false));
        assert_eq!(status(&lead), "booked");
        lead.alerts.push(alert(2, "upset", false));
        assert_eq!(status(&lead), "attention");
        lead.alerts[1] = alert(2, "upset", true);
        assert_eq!(status(&lead), "booked");

        lead.sold = true;
        assert_eq!(status(&lead), "sold");
        lead.sold = false;

        lead.visits.clear();
        lead.requirements = Requirements::default();
        assert_eq!(status(&lead), "new");
    }

    #[test]
    fn leads_can_be_searched_and_filtered() {
        let row = LeadRow::new(&lead(), now());
        let filters = |q: &str, status: &str, area: &str, bhk: &str| Filters {
            q: q.to_string(),
            status: status.to_string(),
            area: area.to_string(),
            bhk: bhk.to_string(),
            project: String::new(),
        };
        for ok in [
            filters("", "", "", ""),
            filters("asha", "", "", ""),
            filters("98000 00", "", "", ""),
            filters(" BANER ", "", "", ""),
            filters("asha", "interested", "baner", "2"),
        ] {
            assert!(ok.matches(&row), "{}", ok.q);
        }
        for wrong in [
            filters("ravi", "", "", ""),
            filters("", "new", "", ""),
            filters("", "", "Wakad", ""),
            filters("asha", "", "", "3"),
        ] {
            assert!(!wrong.matches(&row));
        }
    }

    #[test]
    fn open_alerts_come_first_and_then_the_newest() {
        let mut lead = lead();
        lead.alerts = vec![
            alert(1, "upset", false),
            alert(2, "upset", true),
            alert(3, "upset", false),
        ];
        let ids: Vec<_> = sorted_alerts(alert_rows(&lead, now()))
            .iter()
            .map(|a| a.id)
            .collect();
        assert_eq!(ids, [3, 1, 2]);
    }
}
