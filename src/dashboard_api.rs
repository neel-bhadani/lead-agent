//! The dashboard's data as JSON, for the React pages. Everything comes from the same
//! functions as the old pages, so it has the same limits: `load` in dashboard.rs leaves out
//! what this person may not see, before anything gets here.
//!
//! Each GET answer is {"frame": ..., "page": ...}. The frame is what the menu needs, so
//! the alert count is always as new as the page.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::CookieJar;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::api::{Answer, broken, error, has_csrf};
use crate::dashboard::{
    self, Denied, Filters, Layout, Login, Start, prepare_alerts, prepare_lead, prepare_leads,
    prepare_overview, prepare_visits, who,
};
use crate::login_page::WRONG_CSRF;
use crate::sales_page::{Marked, SaleForm, try_mark, try_undo};
use crate::users::Role;
use crate::web::{App, WebModel};

const ROWS_PER_PAGE: usize = 25;
/// How much of each list the overview shows.
const TODAYS_VISITS: usize = 5;
const OPEN_ALERTS: usize = 5;

fn denied(denied: Denied) -> Response {
    let go = |message: &str, next: &str| {
        let body = json!({ "error": message, "next": next });
        (StatusCode::FORBIDDEN, Json(body)).into_response()
    };
    match denied {
        Denied::NotLoggedIn => error(StatusCode::UNAUTHORIZED, "Please log in."),
        Denied::MustChange => go("Please choose your own password first.", "/password"),
        Denied::IsAdmin => go("This page is for builders.", "/admin"),
        Denied::OwnersOnly(_) => error(StatusCode::FORBIDDEN, "Only an owner can do this."),
        Denied::Problem(problem) => broken(problem),
    }
}

async fn start<M: WebModel>(app: &App<M>, cookies: &CookieJar) -> Result<Start, Response> {
    let login = who(app, cookies, Role::Staff).await.map_err(denied)?;
    dashboard::load(app, login, "").await.map_err(broken)
}

/// For every request that changes something: the login, and the token in the header.
async fn check<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
    headers: &HeaderMap,
) -> Result<Login, Response> {
    let login = who(app, cookies, Role::Staff).await.map_err(denied)?;
    match has_csrf(headers, &login.csrf) {
        true => Ok(login),
        false => Err(error(StatusCode::FORBIDDEN, WRONG_CSRF)),
    }
}

fn answer(frame: Layout, page: impl Serialize) -> Answer {
    Ok(Json(json!({ "frame": frame, "page": page })).into_response())
}

const NOT_FOUND: &str = "This doesn't exist, or you can't see it.";

fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, NOT_FOUND)
}

/// What a list can have in the address. Anything unreadable means the first page.
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ListQuery {
    project: String,
    /// Which of the lists, such as "past".
    show: String,
    page: String,
}

/// One page of a list. A page after the last one becomes the last one.
fn paged(rows: Vec<impl Serialize>, page: &str) -> Value {
    let total = rows.len();
    let pages = total.div_ceil(ROWS_PER_PAGE).max(1);
    let page = page.parse::<usize>().unwrap_or(1).clamp(1, pages);
    let skip = (page - 1) * ROWS_PER_PAGE;
    let rows: Vec<_> = rows.into_iter().skip(skip).take(ROWS_PER_PAGE).collect();
    json!({ "rows": rows, "total": total, "page": page, "pages": pages })
}

pub async fn overview<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Query(query): Query<ListQuery>,
) -> Answer {
    let mut start = start(&app, &cookies).await?;
    start.filter(&query.project);
    let today = start.now.date();
    let mut visits = start.visit_rows();
    visits.retain(|visit| visit.starts_at.date() == today && !visit.refused);
    visits.reverse(); // the earliest first
    let mut alerts = start.alert_rows();
    alerts.retain(|alert| alert.done.is_none());
    let (visits_total, alerts_total) = (visits.len(), alerts.len());
    visits.truncate(TODAYS_VISITS);
    alerts.truncate(OPEN_ALERTS);

    let page = prepare_overview(start, &query.project).await;
    let page = page.map_err(broken)?;
    let data = json!({
        "projects": page.projects,
        "today": { "rows": visits, "total": visits_total },
        "alerts": { "rows": alerts, "total": alerts_total },
        "leads": page.latest,
        "new_today": page.new_today,
        "upcoming_visits": page.upcoming_visits,
        "visits_to_check": page.visits_to_check,
        "other_list_visits": page.other_list_visits,
        "waiting": page.waiting,
        "failed": page.failed,
        "usage": page.usage,
        "warnings": page.warnings,
    });
    answer(page.layout, data)
}

pub async fn leads<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Query(filters): Query<Filters>,
    Query(query): Query<ListQuery>,
) -> Answer {
    let page = prepare_leads(start(&app, &cookies).await?, filters);
    let data = json!({
        "projects": page.projects,
        "statuses": page.statuses,
        "areas": page.areas,
        "bhks": page.bhks,
        "all": page.total,
        "leads": paged(page.leads, &query.page),
    });
    answer(page.layout, data)
}

pub async fn lead<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
) -> Answer {
    let page = prepare_lead(start(&app, &cookies).await?, id).await;
    let page = page.map_err(broken)?.map_err(|frame| {
        // With the menu, so the page can offer a way on.
        let body = json!({ "error": NOT_FOUND, "frame": frame });
        (StatusCode::NOT_FOUND, Json(body)).into_response()
    })?;
    let data = json!(page);
    answer(page.layout, data)
}

pub async fn visits<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Query(query): Query<ListQuery>,
) -> Answer {
    let page = prepare_visits(start(&app, &cookies).await?, &query.project);
    let counts = json!({
        "upcoming": page.upcoming.len(),
        "other": page.other_list.len(),
        "past": page.past.len(),
    });
    let rows = match query.show.as_str() {
        "past" => page.past,
        "other" => page.other_list,
        _ => page.upcoming,
    };
    let data = json!({
        "projects": page.projects,
        "visits_to_check": page.visits_to_check,
        "counts": counts,
        "visits": paged(rows, &query.page),
    });
    answer(page.layout, data)
}

pub async fn alerts<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Query(query): Query<ListQuery>,
) -> Answer {
    let mut start = start(&app, &cookies).await?;
    let project = start.filter(&query.project);
    let projects = crate::projects_page::choices(&start.projects, project);
    let page = prepare_alerts(start);
    let counts = json!({ "open": page.open.len(), "done": page.done.len() });
    let rows = match query.show.as_str() {
        "done" => page.done,
        _ => page.open,
    };
    let data = json!({
        "projects": projects,
        "counts": counts,
        "alerts": paged(rows, &query.page),
    });
    answer(page.layout, data)
}

pub async fn alert_done<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Answer {
    let login = check(&app, &cookies, &headers).await?;
    let done = dashboard::mark_done(&app, login, id).await;
    match done.map_err(broken)? {
        true => Ok(Json(json!({ "done": true })).into_response()),
        false => Err(not_found()),
    }
}

/// {"question": ...} means that nothing is saved yet. The page then asks, and sends the
/// same sale again with "reduce": "yes" or "no".
pub async fn mark_sold<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    headers: HeaderMap,
    Path(id): Path<u32>,
    Json(form): Json<SaleForm>,
) -> Answer {
    let login = check(&app, &cookies, &headers).await?;
    let marked = try_mark(&app, login, id, &form).await;
    Ok(match marked.map_err(broken)? {
        Marked::Saved => Json(json!({ "saved": true })).into_response(),
        Marked::Ask(_, question) => Json(json!({ "question": question })).into_response(),
        Marked::Refused(_, errors) => {
            let body = json!({ "error": errors.join(" ") });
            (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response()
        }
        Marked::NoLead(_) => not_found(),
    })
}

#[derive(Deserialize)]
pub struct Undo {
    sale: u32,
}

pub async fn undo_sale<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    headers: HeaderMap,
    Path(id): Path<u32>,
    Json(undo): Json<Undo>,
) -> Answer {
    let login = check(&app, &cookies, &headers).await?;
    let undone = try_undo(&app, login, id, undo.sale).await;
    let undone = undone.map_err(broken)?.map_err(|_| not_found())?;
    Ok(Json(json!({ "undone": undone })).into_response())
}
