//! The Users page, where an owner manages the people of their own builder.

use std::collections::BTreeSet;
use std::sync::Arc;

use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::CookieJar;
use chrono::NaiveDateTime;
use serde::Deserialize;

use crate::dashboard::{Choice, Layout, MissingPage, Saved, check_form, page, problem, start};
use crate::form::FormData;
use crate::projects_page::choices;
use crate::sqlite::{NewUser, PasswordReset, SqliteStore, User};
use crate::store::StoreError;
use crate::tools::one_line;
use crate::users::{Access, Role, check_email, hash_password, starting_password};
use crate::web::{App, WebModel};

/// A password that is shown once, to give to a new user.
pub struct StartingPassword {
    pub email: String,
    pub password: String,
}

/// One line of the list of password resets.
struct ResetRow {
    when: String,
    email: String,
    by: String,
}

impl From<PasswordReset> for ResetRow {
    fn from(reset: PasswordReset) -> Self {
        let role = if reset.by_admin {
            "Platform admin"
        } else {
            "Owner"
        };
        Self {
            // With the year, because this is a record to keep.
            when: reset.reset_at.format("%-d %b %Y, %H:%M").to_string(),
            email: reset.email,
            by: format!("{role} ({})", reset.by_email),
        }
    }
}

#[derive(Template)]
#[template(path = "users.html")]
struct UsersPage {
    layout: Layout,
    /// Each person, and which projects they see.
    users: Vec<(User, String)>,
    resets: Vec<ResetRow>,
    /// The person who looks at the page. Nobody can switch themselves off.
    me: u32,
    starting: Option<StartingPassword>,
    errors: Vec<String>,
    saved: bool,
    name: String,
    email: String,
}

/// Checks the form for a new user and adds them with a starting password. The Err has
/// the mistakes. Also used by the platform admin for the first owner.
pub async fn add_user(
    store: &SqliteStore,
    role: Role,
    name: &str,
    email: &str,
) -> Result<Result<StartingPassword, Vec<String>>, StoreError> {
    let name = one_line(name);
    let mut errors = vec![];
    if name.is_empty() || name.chars().count() > 80 {
        errors.push("Name is needed, with at most 80 characters.".to_string());
    }
    let email = check_email(email);
    if email.is_none() {
        errors.push("Email must look like name@example.com.".to_string());
    }
    let (Some(email), true) = (email, errors.is_empty()) else {
        return Ok(Err(errors));
    };
    let password = starting_password();
    let password_hash = match hash_password(&password).await {
        Ok(hash) => hash,
        Err(error) => return Ok(Err(vec![error.to_string()])),
    };
    let user = NewUser {
        name,
        email: email.clone(),
        password_hash,
    };
    if !store.add_user(role, &user).await? {
        // It may be used at another builder, so say no more than this.
        let error = "This email address can't be used. Please try another one.";
        return Ok(Err(vec![error.to_string()]));
    }
    Ok(Ok(StartingPassword { email, password }))
}

/// Gives a user of this builder a new starting password, and records that `by` did it. None if there is no such user.
pub async fn reset(
    store: &SqliteStore,
    user_id: u32,
    by: &User,
    now: NaiveDateTime,
    owners_only: bool,
) -> Result<Option<StartingPassword>, StoreError> {
    let users = store.users().await?;
    let user = users.into_iter().find(|user| user.id == user_id);
    let Some(user) = user.filter(|user| !owners_only || user.role == Role::Owner) else {
        return Ok(None);
    };
    let password = starting_password();
    let hash = hash_password(&password).await;
    let hash = hash.map_err(|error| StoreError(error.to_string()))?;
    if !store.reset_password(user_id, &hash, by.id, now).await? {
        return Ok(None);
    }
    Ok(Some(StartingPassword {
        email: user.email,
        password,
    }))
}

pub async fn show<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Query(query): Query<Saved>,
) -> Response {
    match prepare(&app, &cookies).await {
        Ok(mut template) => {
            template.saved = query.saved;
            page(StatusCode::OK, template)
        }
        Err(response) => *response,
    }
}

async fn prepare<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
) -> Result<UsersPage, Box<Response>> {
    let start = start(app, cookies, Role::Owner, "users").await?;
    let failed = |error| Box::new(problem(&error));
    let store = start.store.local();
    let mut users = vec![];
    for user in store.users().await.map_err(failed)? {
        let projects = match store.access_of(&user).await.map_err(failed)? {
            Access::All => "All".to_string(),
            Access::Only(projects) => format!("{} chosen", projects.len()),
        };
        users.push((user, projects));
    }
    let resets = store.password_resets().await.map_err(failed)?;
    Ok(UsersPage {
        layout: start.layout,
        users,
        resets: resets.into_iter().map(ResetRow::from).collect(),
        me: start.user.id,
        starting: None,
        errors: vec![],
        saved: false,
        name: String::new(),
        email: String::new(),
    })
}

/// There is no builder in the form: it is always the owner's own one.
#[derive(Deserialize)]
pub struct AddForm {
    csrf: String,
    name: String,
    email: String,
    role: String,
}

pub async fn add<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Form(form): Form<AddForm>,
) -> Response {
    let login = match check_form(&app, &cookies, Role::Owner, &form.csrf).await {
        Ok(login) => login,
        Err(response) => return *response,
    };
    // Anything else, such as "admin", is not a role that an owner can give.
    let role = match form.role.as_str() {
        "owner" => Role::Owner,
        _ => Role::Staff,
    };
    let added = add_user(login.store.local(), role, &form.name, &form.email).await;
    let mut template = match prepare(&app, &cookies).await {
        Ok(template) => template,
        Err(response) => return *response,
    };
    match added {
        Ok(Ok(starting)) => {
            template.starting = Some(starting);
            page(StatusCode::OK, template)
        }
        Ok(Err(errors)) => {
            template.errors = errors;
            template.name = form.name;
            template.email = form.email;
            page(StatusCode::UNPROCESSABLE_ENTITY, template)
        }
        Err(error) => problem(&error),
    }
}

#[derive(Deserialize)]
pub struct SwitchForm {
    pub csrf: String,
    pub active: String,
}

pub async fn switch<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Form(form): Form<SwitchForm>,
) -> Response {
    let login = match check_form(&app, &cookies, Role::Owner, &form.csrf).await {
        Ok(login) => login,
        Err(response) => return *response,
    };
    let changed = match login.user.id == id {
        true => Ok(false),
        false => {
            let active = form.active == "yes";
            login.store.local().switch_user(id, active).await
        }
    };
    match changed {
        Ok(true) => Redirect::to("/dashboard/users?saved=true").into_response(),
        Ok(false) => missing(&app, &cookies).await,
        Err(error) => problem(&error),
    }
}

/// The same answer for a user of another builder and one that doesn't exist.
async fn missing<M: WebModel>(app: &App<M>, cookies: &CookieJar) -> Response {
    match prepare(app, cookies).await {
        Ok(template) => page(
            StatusCode::NOT_FOUND,
            MissingPage {
                layout: template.layout,
            },
        ),
        Err(response) => *response,
    }
}

// Which projects a person of the sales staff sees

#[derive(Template)]
#[template(path = "access.html")]
struct AccessPage {
    layout: Layout,
    id: u32,
    name: String,
    all: bool,
    projects: Vec<Choice>,
    errors: Vec<String>,
}

/// The page, and what is saved now. The Err is what to show if there is no such person.
async fn prepare_access<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
    id: u32,
) -> Result<(AccessPage, Access), Box<Response>> {
    let start = start(app, cookies, Role::Owner, "users").await?;
    let failed = |error| Box::new(problem(&error));
    let store = start.store.local();
    let users = store.users().await.map_err(failed)?;
    // Owners always see everything.
    let user = users
        .into_iter()
        .find(|user| user.id == id && user.role == Role::Staff);
    let Some(user) = user else {
        let layout = start.layout;
        let missing = page(StatusCode::NOT_FOUND, MissingPage { layout });
        return Err(Box::new(missing));
    };
    let access = store.access_of(&user).await.map_err(failed)?;
    let mut projects = choices(&start.projects, None);
    for project in &mut projects {
        project.selected = access != Access::All && access.allows(project.id);
    }
    let template = AccessPage {
        layout: start.layout,
        id,
        name: user.name,
        all: access == Access::All,
        projects,
        errors: vec![],
    };
    Ok((template, access))
}

pub async fn access<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
) -> Response {
    match prepare_access(&app, &cookies, id).await {
        Ok((template, _)) => page(StatusCode::OK, template),
        Err(response) => *response,
    }
}

pub async fn save_access<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Form(data): Form<Vec<(String, String)>>,
) -> Response {
    let data = FormData(data);
    let login = match check_form(&app, &cookies, Role::Owner, &data.get("csrf")).await {
        Ok(login) => login,
        Err(response) => return *response,
    };
    let (mut template, old) = match prepare_access(&app, &cookies, id).await {
        Ok(prepared) => prepared,
        Err(response) => return *response,
    };
    let ticked = data.all("project");
    for project in &mut template.projects {
        project.selected = ticked.contains(&project.id.to_string());
    }
    let access = match data.get("access").as_str() {
        "all" => Access::All,
        "chosen" => {
            let shown = template.projects.iter();
            let mut ids: BTreeSet<u32> = shown.filter(|p| p.selected).map(|p| p.id).collect();
            // Those of the other mode are not on the page, so they stay as they are.
            if let Access::Only(old) = old {
                let on_page = |id: &u32| template.projects.iter().any(|p| p.id == *id);
                ids.extend(old.into_iter().filter(|id| !on_page(id)));
            }
            Access::Only(ids)
        }
        // Never guess, because one of the two shows everything.
        _ => {
            template.errors = vec!["Choose all projects or only chosen ones.".to_string()];
            return page(StatusCode::UNPROCESSABLE_ENTITY, template);
        }
    };
    match login.store.local().save_access(id, &access).await {
        Ok(true) => Redirect::to("/dashboard/users?saved=true").into_response(),
        Ok(false) => missing(&app, &cookies).await,
        Err(error) => problem(&error),
    }
}

#[derive(Deserialize)]
pub struct ButtonForm {
    pub csrf: String,
}

pub async fn new_password<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Form(form): Form<ButtonForm>,
) -> Response {
    let login = match check_form(&app, &cookies, Role::Owner, &form.csrf).await {
        Ok(login) => login,
        Err(response) => return *response,
    };
    // For your own password there is the "change password" page.
    let starting = match login.user.id == id {
        true => Ok(None),
        false => {
            let now = (app.clock)();
            reset(login.store.local(), id, &login.user, now, false).await
        }
    };
    match starting {
        Ok(None) => missing(&app, &cookies).await,
        Ok(starting) => match prepare(&app, &cookies).await {
            Ok(mut template) => {
                template.starting = starting;
                page(StatusCode::OK, template)
            }
            Err(response) => *response,
        },
        Err(error) => problem(&error),
    }
}
