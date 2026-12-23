//! The builder's private page: leads, requirements, visits and alerts.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::CookieJar;
use chrono::{Datelike, NaiveDateTime};
use serde::Deserialize;

use crate::cards::{Card, price_text};
use crate::chat::{RecentTimes, lock};
use crate::projects::Availability;
use crate::settings::Settings;
use crate::store::{Lead, Sender, VisitState};
use crate::token;
use crate::tools::{VISIT_BOOKED, VISIT_REFUSED, VISIT_REQUESTED, visit_text};
use crate::web::{App, WebModel, WebStore, session_cookie};

const LATEST_LEADS: usize = 5;
const COOKIE: &str = "__Host-dashboard";
/// For everybody together, to stop password guessing.
pub const MAX_LOGINS_PER_MINUTE: usize = 5;
const STAY_LOGGED_IN: Duration = Duration::from_secs(8 * 60 * 60);

struct Session {
    ends: Instant,
    /// A secret in every form, like @csrf in Laravel. Other websites can't read it.
    csrf: String,
}

/// It has no `Debug` on purpose, so it can't be printed by accident.
pub struct Dashboard {
    password_hash: String,
    /// Everybody who is logged in, found by the hash of their cookie.
    /// Kept in memory, so restarting the app logs everybody out.
    sessions: Mutex<HashMap<String, Session>>,
    logins: Mutex<RecentTimes>,
}

impl Dashboard {
    /// None if the password is missing or blank: then there is no dashboard.
    pub fn new(password: Option<&str>) -> Option<Self> {
        let password = password.unwrap_or_default().trim();
        if password.is_empty() {
            return None;
        }
        Some(Self {
            password_hash: token::hash(password),
            sessions: Mutex::default(),
            logins: Mutex::default(),
        })
    }

    /// The CSRF token of this browser's session, or None if it is not logged in.
    fn session(&self, cookies: &CookieJar, now: Instant) -> Option<String> {
        let cookie = cookies.get(COOKIE)?;
        let mut sessions = lock(&self.sessions);
        sessions.retain(|_, session| session.ends > now);
        let session = sessions.get(&token::hash(cookie.value()))?;
        Some(session.csrf.clone())
    }

    /// Returns the value for a new login cookie.
    fn start_session(&self, now: Instant) -> String {
        let token = token::new_token();
        let session = Session {
            ends: now + STAY_LOGGED_IN,
            csrf: token::new_token(),
        };
        lock(&self.sessions).insert(token::hash(&token), session);
        token
    }
}

// The pages. Askama is like Blade: {{ value }} is always made safe for HTML.

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage {
    brand: String,
    initial: char,
    error: &'static str,
}

/// What layout.html needs on every page.
pub struct Layout {
    pub brand: String,
    pub initial: char,
    /// The menu item to highlight.
    pub active: &'static str,
    pub csrf: String,
    pub open_alerts: usize,
    /// The mode that is in use now.
    pub connected: bool,
}

#[derive(Template)]
#[template(path = "overview.html")]
struct OverviewPage {
    layout: Layout,
    new_today: usize,
    upcoming_visits: usize,
    visits_to_check: usize,
    /// Changes that are not in the CRM yet.
    waiting: usize,
    failed: usize,
    latest: Vec<LeadRow>,
}

#[derive(Template)]
#[template(path = "leads.html")]
struct LeadsPage {
    layout: Layout,
    filters: Filters,
    statuses: [Status; 4],
    areas: Vec<String>,
    bhks: Vec<String>,
    total: usize,
    leads: Vec<LeadRow>,
}

#[derive(Template)]
#[template(path = "lead.html")]
struct LeadPage {
    layout: Layout,
    lead: LeadRow,
    first_seen: String,
    /// Every question of the builder, with the answer if there is one.
    answers: Vec<(String, Option<String>)>,
    pending: Option<String>,
    visits: Vec<VisitRow>,
    alerts: Vec<AlertRow>,
    messages: Vec<MessageRow>,
}

#[derive(Template)]
#[template(path = "visits.html")]
struct VisitsPage {
    layout: Layout,
    visits_to_check: usize,
    upcoming: Vec<VisitRow>,
    past: Vec<VisitRow>,
}

#[derive(Template)]
#[template(path = "alerts.html")]
struct AlertsPage {
    layout: Layout,
    open: Vec<AlertRow>,
    done: Vec<AlertRow>,
}

#[derive(Template)]
#[template(path = "missing.html")]
pub struct MissingPage {
    pub layout: Layout,
}

// Rows with everything already turned into text.

#[derive(Clone, Copy, PartialEq)]
enum Status {
    NeedsAttention,
    VisitBooked,
    Interested,
    New,
}

impl Status {
    const ALL: [Self; 4] = [
        Self::NeedsAttention,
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
    fn key(&self) -> &'static str {
        match self {
            Self::NeedsAttention => "attention",
            Self::VisitBooked => "booked",
            Self::Interested => "interested",
            Self::New => "new",
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::NeedsAttention => "Needs attention",
            Self::VisitBooked => "Visit booked",
            Self::Interested => "Interested",
            Self::New => "New",
        }
    }
}

struct LeadRow {
    id: u32,
    name: String,
    phone: Option<String>,
    kind: String,
    area: String,
    bhk: String,
    budget: String,
    status: Status,
    last_message: String,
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
        }
    }
}

struct VisitRow {
    lead_id: u32,
    name: String,
    phone: Option<String>,
    project_name: String,
    starts_at: NaiveDateTime,
    date: String,
    time: String,
    past: bool,
    /// Set if the visit is still to come but the property is Sold or Hidden.
    problem: Option<&'static str>,
    /// Set if the visit is not booked in the builder's CRM.
    not_booked: Option<&'static str>,
    refused: bool,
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
                starts_at,
                date: visit.date.format("%a, %-d %b %Y").to_string(),
                time: visit.time.format("%H:%M").to_string(),
                past: starts_at < now,
                problem: (starts_at >= now
                    && visit.state != VisitState::Refused
                    && visit.project_status != Availability::Available)
                    .then_some(visit.project_status.name()),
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

struct AlertRow {
    id: u32,
    lead_id: u32,
    name: String,
    phone: Option<String>,
    reason: String,
    summary: String,
    created_at: NaiveDateTime,
    time: String,
    done: Option<String>,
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

struct MessageRow {
    from_ai: bool,
    text: String,
    time: String,
    cards: Vec<String>,
}

fn display_name(lead: &Lead) -> String {
    lead.contact.name.clone().unwrap_or(lead.name.clone())
}

fn reason_text(reason: &str) -> &str {
    match reason {
        VISIT_BOOKED => "Visit booked",
        VISIT_REQUESTED => "Visit requested, please confirm it",
        VISIT_REFUSED => "Visit not accepted by the CRM, please contact the buyer",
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
}

impl Filters {
    fn active(&self) -> bool {
        [&self.q, &self.status, &self.area, &self.bhk]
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

async fn login_page<M: WebModel, S: WebStore>(
    app: &App<M, S>,
    status: StatusCode,
    error: &'static str,
) -> Response {
    match app.chat.store.settings().await {
        Ok(settings) => {
            let template = LoginPage {
                initial: settings.initial(),
                brand: settings.builder_name,
                error,
            };
            page(status, template)
        }
        Err(error) => problem(&error),
    }
}

/// What every page starts with, once we know the visitor is logged in.
pub struct Start {
    pub layout: Layout,
    pub settings: Settings,
    leads: Vec<Lead>,
    pub now: NaiveDateTime,
}

/// Checks the login and loads the leads. If that fails, the Err is the page to show.
pub async fn start<M: WebModel, S: WebStore>(
    app: &App<M, S>,
    cookies: &CookieJar,
    active: &'static str,
) -> Result<Start, Box<Response>> {
    let session = app
        .dashboard
        .as_ref()
        .and_then(|dashboard| dashboard.session(cookies, Instant::now()));
    let Some(csrf) = session else {
        return Err(Box::new(
            login_page(app, StatusCode::UNAUTHORIZED, "").await,
        ));
    };
    let settings = match app.chat.store.settings().await {
        Ok(settings) => settings,
        Err(error) => return Err(Box::new(problem(&error))),
    };
    let leads = match app.chat.store.all_leads().await {
        Ok(leads) => leads,
        Err(error) => return Err(Box::new(problem(&error))),
    };
    let connected = match app.chat.store.connection().await {
        Ok(connection) => connection.connected,
        Err(error) => return Err(Box::new(problem(&error))),
    };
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
        },
        settings,
        leads,
        now: (app.chat.clock)(),
    })
}

pub async fn overview<M: WebModel, S: WebStore>(
    State(app): State<Arc<App<M, S>>>,
    cookies: CookieJar,
) -> Response {
    let Start {
        layout, leads, now, ..
    } = match start(&app, &cookies, "overview").await {
        Ok(start) => start,
        Err(response) => return *response,
    };
    let created_today = |lead: &&Lead| lead.created_at.is_some_and(|at| at.date() == now.date());
    let queue = match app.chat.store.queue().await {
        Ok(queue) => queue,
        Err(error) => return problem(&error),
    };
    let queued = |failed| {
        let items = queue.iter().filter(|item| item.current);
        items.filter(|item| item.failed == failed).count()
    };
    let template = OverviewPage {
        layout,
        waiting: queued(false),
        failed: queued(true),
        visits_to_check: visits_to_check(&leads, now),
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
    };
    page(StatusCode::OK, template)
}

pub async fn leads<M: WebModel, S: WebStore>(
    State(app): State<Arc<App<M, S>>>,
    cookies: CookieJar,
    Query(filters): Query<Filters>,
) -> Response {
    let Start {
        layout, leads, now, ..
    } = match start(&app, &cookies, "leads").await {
        Ok(start) => start,
        Err(response) => return *response,
    };
    // Sets keep each choice once and in order. The key ignores letter case.
    let areas: BTreeMap<String, String> = leads
        .iter()
        .filter_map(|lead| lead.requirements.area.clone())
        .map(|area| (area.to_lowercase(), area))
        .collect();
    let bhks: BTreeSet<u8> = leads.iter().filter_map(|l| l.requirements.bhk).collect();

    let template = LeadsPage {
        layout,
        statuses: Status::ALL,
        areas: areas.into_values().collect(),
        bhks: bhks.into_iter().map(|n| n.to_string()).collect(),
        total: leads.len(),
        // The newest lead first.
        leads: leads
            .iter()
            .rev()
            .map(|lead| LeadRow::new(lead, now))
            .filter(|row| filters.matches(row))
            .collect(),
        filters,
    };
    page(StatusCode::OK, template)
}

pub async fn lead<M: WebModel, S: WebStore>(
    State(app): State<Arc<App<M, S>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
) -> Response {
    let Start {
        layout,
        settings,
        leads,
        now,
    } = match start(&app, &cookies, "leads").await {
        Ok(start) => start,
        Err(response) => return *response,
    };
    let Some(lead) = leads.iter().find(|lead| lead.id == id) else {
        return page(StatusCode::NOT_FOUND, MissingPage { layout });
    };
    let messages = match app.chat.store.recent_messages(id, u32::MAX).await {
        Ok(messages) => messages,
        Err(error) => return problem(&error),
    };
    let template = LeadPage {
        layout,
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
    };
    page(StatusCode::OK, template)
}

/// Open alerts first, and the newest first within each group.
fn sorted_alerts(mut alerts: Vec<AlertRow>) -> Vec<AlertRow> {
    alerts.sort_by_key(|alert| (alert.done.is_some(), Reverse((alert.created_at, alert.id))));
    alerts
}

pub async fn visits<M: WebModel, S: WebStore>(
    State(app): State<Arc<App<M, S>>>,
    cookies: CookieJar,
) -> Response {
    let Start {
        layout, leads, now, ..
    } = match start(&app, &cookies, "visits").await {
        Ok(start) => start,
        Err(response) => return *response,
    };
    let (mut past, mut upcoming): (Vec<_>, Vec<_>) = leads
        .iter()
        .flat_map(|lead| visit_rows(lead, now))
        .partition(|visit| visit.past);
    upcoming.sort_by_key(|visit| visit.starts_at);
    past.sort_by_key(|visit| Reverse(visit.starts_at));
    let template = VisitsPage {
        layout,
        visits_to_check: visits_to_check(&leads, now),
        upcoming,
        past,
    };
    page(StatusCode::OK, template)
}

pub async fn alerts<M: WebModel, S: WebStore>(
    State(app): State<Arc<App<M, S>>>,
    cookies: CookieJar,
) -> Response {
    let Start {
        layout, leads, now, ..
    } = match start(&app, &cookies, "alerts").await {
        Ok(start) => start,
        Err(response) => return *response,
    };
    let all = leads
        .iter()
        .flat_map(|lead| alert_rows(lead, now))
        .collect();
    let (done, open) = sorted_alerts(all)
        .into_iter()
        .partition(|alert| alert.done.is_some());
    page(StatusCode::OK, AlertsPage { layout, open, done })
}

#[derive(Deserialize)]
pub struct DoneForm {
    csrf: String,
    /// Set when the button was on a lead's page, to go back there.
    lead: Option<u32>,
}

pub async fn alert_done<M: WebModel, S: WebStore>(
    State(app): State<Arc<App<M, S>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Form(form): Form<DoneForm>,
) -> Response {
    if let Err(response) = check_form(&app, &cookies, &form.csrf).await {
        return *response;
    }
    if let Err(error) = app.chat.store.mark_alert_done(id, (app.chat.clock)()).await {
        return problem(&error);
    }
    match form.lead {
        Some(lead) => Redirect::to(&format!("/dashboard/leads/{lead}")),
        None => Redirect::to("/dashboard/alerts"),
    }
    .into_response()
}

/// Every dashboard form must come from a logged-in browser and carry its token.
pub async fn check_form<M: WebModel, S: WebStore>(
    app: &App<M, S>,
    cookies: &CookieJar,
    csrf: &str,
) -> Result<(), Box<Response>> {
    let session = app
        .dashboard
        .as_ref()
        .and_then(|dashboard| dashboard.session(cookies, Instant::now()));
    match session {
        None => Err(Box::new(
            login_page(app, StatusCode::UNAUTHORIZED, "").await,
        )),
        Some(token) if token::hash(&token) == token::hash(csrf) => Ok(()),
        Some(_) => {
            let message = "This page is out of date. Please go back, refresh it and try again.";
            Err(Box::new((StatusCode::FORBIDDEN, message).into_response()))
        }
    }
}

#[derive(Deserialize)]
pub struct Login {
    password: String,
}

pub async fn log_in<M: WebModel, S: WebStore>(
    State(app): State<Arc<App<M, S>>>,
    cookies: CookieJar,
    Form(login): Form<Login>,
) -> Response {
    let Some(dashboard) = &app.dashboard else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let now = Instant::now();
    if !lock(&dashboard.logins).allow(MAX_LOGINS_PER_MINUTE, now) {
        let error = "Too many tries. Please wait a minute.";
        return login_page(&app, StatusCode::TOO_MANY_REQUESTS, error).await;
    }
    // Comparing hashes means the time taken says nothing about the real password.
    if token::hash(login.password.trim()) != dashboard.password_hash {
        let error = "That password is not right.";
        return login_page(&app, StatusCode::UNAUTHORIZED, error).await;
    }

    let cookie = session_cookie(COOKIE, dashboard.start_session(now));
    (cookies.add(cookie), Redirect::to("/dashboard")).into_response()
}

#[derive(Deserialize)]
pub struct LogoutForm {
    csrf: String,
}

pub async fn log_out<M: WebModel, S: WebStore>(
    State(app): State<Arc<App<M, S>>>,
    cookies: CookieJar,
    Form(form): Form<LogoutForm>,
) -> Response {
    if let Err(response) = check_form(&app, &cookies, &form.csrf).await {
        return *response;
    }
    if let (Some(dashboard), Some(cookie)) = (&app.dashboard, cookies.get(COOKIE)) {
        lock(&dashboard.sessions).remove(&token::hash(cookie.value()));
    }
    Redirect::to("/dashboard").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Alert, Contact, Requirements, Visit};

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
        }
    }

    fn alert(id: u32, reason: &str, done: bool) -> Alert {
        Alert {
            id,
            reason: reason.to_string(),
            summary: "Test".to_string(),
            created_at: now(),
            done_at: done.then(now),
        }
    }

    #[test]
    fn a_login_stops_working_after_eight_hours() {
        let dashboard = Dashboard::new(Some("fake-test-password")).unwrap();
        let start = Instant::now();
        let token = dashboard.start_session(start);
        let cookies = CookieJar::new().add(session_cookie(COOKIE, token));

        let almost = start + STAY_LOGGED_IN - Duration::from_secs(1);
        assert!(dashboard.session(&cookies, almost).is_some());
        let end = start + STAY_LOGGED_IN;
        assert!(dashboard.session(&cookies, end).is_none());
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
            project_status: Availability::Available,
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
