//! The platform admin's pages: builders, their limits and their owners. There are only
//! numbers about leads and visits here, and no way to open a chat.

use std::sync::Arc;

use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::CookieJar;
use serde::Deserialize;

use crate::dashboard::{Saved, page, problem};
use crate::login_page::{Visitor, csrf_is_right, please_log_in, visitor, wrong_csrf};
use crate::sqlite::{Builder, Usage, User};
use crate::store::StoreError;
use crate::tools::one_line;
use crate::users::Role;
use crate::users_page::{ButtonForm, StartingPassword, SwitchForm, add_user, reset};
use crate::web::{App, WebModel};

const MAX_LEADS: u32 = 1_000_000;
const MAX_AI_CALLS: u32 = 10_000_000;

struct Row {
    builder: Builder,
    leads: u32,
    visits: u32,
    usage: Usage,
}

#[derive(Template)]
#[template(path = "admin.html")]
struct BuildersPage {
    csrf: String,
    rows: Vec<Row>,
    errors: Vec<String>,
    name: String,
    slug: String,
}

#[derive(Template)]
#[template(path = "admin_builder.html")]
struct BuilderPage {
    csrf: String,
    row: Row,
    warnings: Vec<String>,
    owners: Vec<User>,
    starting: Option<StartingPassword>,
    errors: Vec<String>,
    saved: bool,
    name: String,
    email: String,
}

type Page<T> = Result<T, Box<Response>>;

fn failed(error: StoreError) -> Box<Response> {
    Box::new(problem(&error))
}

/// Lets only a platform admin in, and returns the CSRF token. For a form, `sent` is the
/// token that came with it.
async fn admin<M: WebModel>(app: &App<M>, cookies: &CookieJar, sent: Option<&str>) -> Page<String> {
    Ok(admin_visitor(app, cookies, sent).await?.csrf)
}

async fn admin_visitor<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
    sent: Option<&str>,
) -> Page<Visitor> {
    let found = visitor(&app.database, cookies, (app.clock)()).await;
    let Some(visitor) = found.map_err(failed)? else {
        return Err(Box::new(please_log_in()));
    };
    if visitor.user.role != Role::Admin {
        let message = "This page is only for the platform admin.";
        return Err(Box::new((StatusCode::FORBIDDEN, message).into_response()));
    }
    if visitor.user.must_change {
        return Err(Box::new(Redirect::to("/password").into_response()));
    }
    if sent.is_some_and(|sent| !csrf_is_right(&visitor, sent)) {
        return Err(Box::new(wrong_csrf()));
    }
    Ok(visitor)
}

async fn row<M: WebModel>(app: &App<M>, builder: Builder) -> Result<Row, StoreError> {
    let (leads, visits) = app.database.totals(builder.id).await?;
    let store = app.database.builder(builder.id);
    Ok(Row {
        leads,
        visits,
        usage: store.usage((app.clock)()).await?,
        builder,
    })
}

async fn builders_page<M: WebModel>(app: &App<M>, csrf: String) -> Page<BuildersPage> {
    let mut rows = vec![];
    for builder in app.database.builders().await.map_err(failed)? {
        rows.push(row(app, builder).await.map_err(failed)?);
    }
    Ok(BuildersPage {
        csrf,
        rows,
        errors: vec![],
        name: String::new(),
        slug: String::new(),
    })
}

async fn builder_page<M: WebModel>(app: &App<M>, csrf: String, id: u32) -> Page<BuilderPage> {
    let found = app.database.builder_by_id(id).await.map_err(failed)?;
    let Some(builder) = found else {
        let message = "There is no such builder.";
        return Err(Box::new((StatusCode::NOT_FOUND, message).into_response()));
    };
    let users = app.database.builder(id).users().await.map_err(failed)?;
    let row = row(app, builder).await.map_err(failed)?;
    Ok(BuilderPage {
        csrf,
        warnings: row.usage.warnings(),
        row,
        owners: users
            .into_iter()
            .filter(|user| user.role == Role::Owner)
            .collect(),
        starting: None,
        errors: vec![],
        saved: false,
        name: String::new(),
        email: String::new(),
    })
}

/// Both ways end with a page to show.
fn either(result: Page<Response>) -> Response {
    result.unwrap_or_else(|response| *response)
}

fn to_builder(id: u32) -> Response {
    Redirect::to(&format!("/admin/builders/{id}?saved=true")).into_response()
}

pub async fn list<M: WebModel>(State(app): State<Arc<App<M>>>, cookies: CookieJar) -> Response {
    let shown = async {
        let csrf = admin(&app, &cookies, None).await?;
        Ok(page(StatusCode::OK, builders_page(&app, csrf).await?))
    };
    either(shown.await)
}

pub async fn builder<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Query(query): Query<Saved>,
) -> Response {
    let shown = async {
        let csrf = admin(&app, &cookies, None).await?;
        let mut template = builder_page(&app, csrf, id).await?;
        template.saved = query.saved;
        Ok(page(StatusCode::OK, template))
    };
    either(shown.await)
}

#[derive(Deserialize)]
pub struct BuilderForm {
    csrf: String,
    name: String,
    slug: String,
}

pub async fn add<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Form(form): Form<BuilderForm>,
) -> Response {
    let added = async {
        let csrf = admin(&app, &cookies, Some(&form.csrf)).await?;
        let name = one_line(&form.name);
        let slug = form.slug.trim();
        let mut errors = vec![];
        if name.is_empty() || name.chars().count() > 60 {
            errors.push("Name is needed, with at most 60 characters.".to_string());
        }
        if !is_slug(slug) {
            let error = "Chat link needs 3 to 40 small letters, numbers or -, such as demo-homes.";
            errors.push(error.to_string());
        }
        if errors.is_empty() {
            let id = app.database.add_builder(&name, slug).await;
            if let Some(id) = id.map_err(failed)? {
                return Ok(to_builder(id));
            }
            errors.push("This chat link is already used.".to_string());
        }
        let mut template = builders_page(&app, csrf).await?;
        template.errors = errors;
        template.name = form.name.clone();
        template.slug = form.slug.clone();
        Ok(page(StatusCode::UNPROCESSABLE_ENTITY, template))
    };
    either(added.await)
}

fn is_slug(text: &str) -> bool {
    (3..=40).contains(&text.len())
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !text.starts_with('-')
        && !text.ends_with('-')
}

pub async fn switch<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Form(form): Form<SwitchForm>,
) -> Response {
    let switched = async {
        admin(&app, &cookies, Some(&form.csrf)).await?;
        let active = form.active == "yes";
        let saved = app.database.switch_builder(id, active).await;
        saved.map_err(failed)?;
        Ok(to_builder(id))
    };
    either(switched.await)
}

#[derive(Deserialize)]
pub struct LimitsForm {
    csrf: String,
    leads: String,
    ai_calls: String,
}

pub async fn save_limits<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Form(form): Form<LimitsForm>,
) -> Response {
    let saved = async {
        let csrf = admin(&app, &cookies, Some(&form.csrf)).await?;
        let number = |text: &str, max: u32| text.trim().parse().ok().filter(|n| *n <= max);
        let limits = number(&form.leads, MAX_LEADS).zip(number(&form.ai_calls, MAX_AI_CALLS));
        let Some((leads, ai_calls)) = limits else {
            let mut template = builder_page(&app, csrf, id).await?;
            template.errors = vec!["Both limits must be whole numbers.".to_string()];
            return Ok(page(StatusCode::UNPROCESSABLE_ENTITY, template));
        };
        let saved = app.database.save_limits(id, leads, ai_calls).await;
        saved.map_err(failed)?;
        Ok(to_builder(id))
    };
    either(saved.await)
}

#[derive(Deserialize)]
pub struct OwnerForm {
    csrf: String,
    name: String,
    email: String,
}

pub async fn add_owner<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Form(form): Form<OwnerForm>,
) -> Response {
    let added = async {
        let csrf = admin(&app, &cookies, Some(&form.csrf)).await?;
        builder_page(&app, csrf.clone(), id).await?; // stops if there is no such builder
        let store = app.database.builder(id);
        let added = add_user(&store, Role::Owner, &form.name, &form.email).await;
        let added = added.map_err(failed)?;
        let mut template = builder_page(&app, csrf, id).await?;
        match added {
            Ok(starting) => {
                template.starting = Some(starting);
                Ok(page(StatusCode::OK, template))
            }
            Err(errors) => {
                template.errors = errors;
                template.name = form.name.clone();
                template.email = form.email.clone();
                Ok(page(StatusCode::UNPROCESSABLE_ENTITY, template))
            }
        }
    };
    either(added.await)
}

pub async fn new_password<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path((id, user_id)): Path<(u32, u32)>,
    Form(form): Form<ButtonForm>,
) -> Response {
    let changed = async {
        let Visitor { user, csrf } = admin_visitor(&app, &cookies, Some(&form.csrf)).await?;
        let store = app.database.builder(id);
        let starting = reset(&store, user_id, &user, (app.clock)(), true).await;
        let starting = starting.map_err(failed)?;
        let mut template = builder_page(&app, csrf, id).await?;
        if starting.is_none() {
            template.errors = vec!["There is no such owner.".to_string()];
            return Ok(page(StatusCode::NOT_FOUND, template));
        }
        template.starting = starting;
        Ok(page(StatusCode::OK, template))
    };
    either(changed.await)
}
