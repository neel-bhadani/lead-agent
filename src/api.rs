//! The JSON API for the React pages. It has the same rules as the old forms, because both
//! call the same functions in login_page.rs.
//!
//! The login stays in the HttpOnly cookie, which JavaScript can't read. Every request that
//! changes something for a logged-in person needs the CSRF token in the X-CSRF-Token
//! header. A page gets it from GET /api/session.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::CookieJar;
use serde::Deserialize;
use serde_json::json;

use crate::login_page::{
    self, NewPassword, Refused, Visitor, WRONG_CSRF, address_of, first_page_of,
};
use crate::store::StoreError;
use crate::token;
use crate::web::{App, WebModel};

const CSRF_HEADER: &str = "x-csrf-token";

/// The Err of every function here is the answer to send.
pub type Answer = Result<Response, Response>;

pub fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

pub fn broken(problem: StoreError) -> Response {
    eprintln!("The API could not answer. {problem}"); // the real problem is only for us
    let message = "Sorry, this is not working right now. Please try again.";
    error(StatusCode::INTERNAL_SERVER_ERROR, message)
}

fn refused(refused: Refused) -> Response {
    match refused {
        Refused::Problem(problem) => broken(problem),
        // The field tells the page where to show the message.
        Refused::Because {
            status,
            field,
            error,
        } => (status, Json(json!({ "error": error, "field": field }))).into_response(),
    }
}

async fn visitor<M: WebModel>(app: &App<M>, cookies: &CookieJar) -> Result<Visitor, Response> {
    let found = login_page::visitor(&app.database, cookies, (app.clock)()).await;
    let please = || error(StatusCode::UNAUTHORIZED, "Please log in.");
    found.map_err(broken)?.ok_or_else(please)
}

/// If the token in the header is the one of this login.
pub fn has_csrf(headers: &HeaderMap, right: &str) -> bool {
    let sent = headers.get(CSRF_HEADER);
    let sent = sent.and_then(|value| value.to_str().ok());
    // Comparing hashes means the time taken says nothing about the right value.
    token::hash(sent.unwrap_or_default()) == token::hash(right)
}

/// For every request that changes something. Like the csrf middleware in Laravel.
async fn visitor_with_csrf<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
    headers: &HeaderMap,
) -> Result<Visitor, Response> {
    let visitor = visitor(app, cookies).await?;
    match has_csrf(headers, &visitor.csrf) {
        true => Ok(visitor),
        false => Err(error(StatusCode::FORBIDDEN, WRONG_CSRF)),
    }
}

/// Who is logged in, for showing only. What they may do is checked with each request.
pub async fn session<M: WebModel>(State(app): State<Arc<App<M>>>, cookies: CookieJar) -> Answer {
    let visitor = visitor(&app, &cookies).await?;
    let user = visitor.user;
    let session = json!({
        "email": user.email,
        "role": user.role.key(),
        "must_change": user.must_change,
        "home": login_page::home_of(&user),
        "csrf": visitor.csrf,
    });
    Ok(Json(session).into_response())
}

#[derive(Deserialize)]
pub struct Login {
    email: String,
    password: String,
}

pub async fn log_in<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    parts: Parts,
    Json(login): Json<Login>,
) -> Answer {
    let address = address_of(app.proxy, &parts);
    let user = login_page::try_log_in(&app, &address, &login.email, &login.password).await;
    let user = user.map_err(refused)?;
    let cookies = login_page::start(&app, cookies, &user).await;
    let next = Json(json!({ "next": first_page_of(&user) }));
    Ok((cookies.map_err(broken)?, next).into_response())
}

pub async fn log_out<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    headers: HeaderMap,
) -> Answer {
    visitor_with_csrf(&app, &cookies, &headers).await?;
    let cookies = login_page::end(&app, cookies).await.map_err(broken)?;
    Ok((cookies, Json(json!({ "next": "/login" }))).into_response())
}

pub async fn change_password<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    parts: Parts,
    Json(new): Json<NewPassword>,
) -> Answer {
    let visitor = visitor_with_csrf(&app, &cookies, &parts.headers).await?;
    let changed =
        login_page::try_change(&app, &visitor.user, &address_of(app.proxy, &parts), &new).await;
    changed.map_err(refused)?;
    let cookies = login_page::start(&app, cookies, &visitor.user).await;
    let next = Json(json!({ "next": login_page::home_of(&visitor.user) }));
    Ok((cookies.map_err(broken)?, next).into_response())
}
