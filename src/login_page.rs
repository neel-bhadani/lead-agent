//! Logging in and out, and choosing a password. The same for owners, staff and the
//! platform admin.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Instant;

use askama::Template;
use axum::extract::{ConnectInfo, Form, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::{Cookie, CookieJar};
use chrono::{NaiveDateTime, TimeDelta};
use serde::Deserialize;

use crate::dashboard::{page, problem};
use crate::sqlite::{Database, User};
use crate::store::StoreError;
use crate::token;
use crate::users::{Role, check_password, hash_password, password_matches};
use crate::web::{App, WebModel, session_cookie};

const COOKIE: &str = "__Host-login";
const STAY_LOGGED_IN_HOURS: i64 = 8;

/// The person behind a request, and the secret that all of their forms must have.
#[derive(Debug)]
pub struct Visitor {
    pub user: User,
    /// Like @csrf in Laravel. Other websites can't read it.
    pub csrf: String,
}

/// Made from the login cookie, so it needs no place in the database. The database only
/// has another hash of the cookie, and nobody can get from one to the other.
fn csrf_of(cookie: &str) -> String {
    token::hash(&format!("csrf {cookie}"))
}

/// Who is logged in on this browser. The only place that reads the login cookie.
pub async fn visitor(
    database: &Database,
    cookies: &CookieJar,
    now: NaiveDateTime,
) -> Result<Option<Visitor>, StoreError> {
    let Some(cookie) = cookies.get(COOKIE) else {
        return Ok(None);
    };
    let user = database
        .logged_in(&token::hash(cookie.value()), now)
        .await?;
    Ok(user.map(|user| Visitor {
        user,
        csrf: csrf_of(cookie.value()),
    }))
}

/// If a form came from a page of this visitor.
pub fn csrf_is_right(visitor: &Visitor, csrf: &str) -> bool {
    // Comparing hashes means the time taken says nothing about the right value.
    token::hash(&visitor.csrf) == token::hash(csrf)
}

pub fn wrong_csrf() -> Response {
    let message = "This page is out of date. Please go back, refresh it and try again.";
    (StatusCode::FORBIDDEN, message).into_response()
}

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage {
    error: &'static str,
}

#[derive(Template)]
#[template(path = "password.html")]
struct PasswordPage {
    csrf: String,
    /// Somebody else made the password, so a new one is needed first.
    must_change: bool,
    email: String,
    error: String,
    home: &'static str,
}

fn login_page(status: StatusCode, error: &'static str) -> Response {
    page(status, LoginPage { error })
}

/// What anybody sees who opens a private page without being logged in.
pub fn please_log_in() -> Response {
    login_page(StatusCode::UNAUTHORIZED, "")
}

fn home_of(user: &User) -> &'static str {
    match user.role {
        Role::Admin => "/admin",
        Role::Owner | Role::Staff => "/dashboard",
    }
}

pub async fn show<M: WebModel>(State(app): State<Arc<App<M>>>, cookies: CookieJar) -> Response {
    match visitor(&app.database, &cookies, (app.clock)()).await {
        Ok(Some(visitor)) => Redirect::to(home_of(&visitor.user)).into_response(),
        Ok(None) => login_page(StatusCode::OK, ""),
        Err(error) => problem(&error),
    }
}

/// The network address of the visitor. Our server only listens on this computer, so
/// behind Codespaces or another proxy the real address is the last one in the header:
/// the proxy adds it at the end, and what is before it can be made up.
fn address_of(parts: &Parts) -> String {
    let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>();
    let peer = peer.map(|info| info.0.ip());
    let forwarded = parts.headers.get_all("x-forwarded-for").iter().next_back();
    let forwarded: Option<IpAddr> =
        forwarded.and_then(|value| value.to_str().ok()?.rsplit(',').next()?.trim().parse().ok());
    let address = match (peer, forwarded) {
        (Some(peer), _) if !peer.is_loopback() => Some(peer),
        (peer, forwarded) => forwarded.or(peer),
    };
    match address {
        // One home gets a whole block of these, so count the block.
        Some(IpAddr::V6(ip)) => format!("{:x?}", &ip.segments()[..4]),
        Some(ip) => ip.to_string(),
        None => String::new(),
    }
}

#[derive(Deserialize)]
pub struct LoginForm {
    email: String,
    password: String,
}

pub async fn log_in<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    parts: Parts,
    Form(form): Form<LoginForm>,
) -> Response {
    let email = form.email.trim().to_lowercase();
    if !app
        .logins
        .allow(&email, &address_of(&parts), Instant::now())
    {
        let error = "Too many tries. Please wait 15 minutes and try again.";
        return login_page(StatusCode::TOO_MANY_REQUESTS, error);
    }
    let found = match app.database.user_by_email(&email).await {
        Ok(found) => found.filter(|(user, _)| user.active),
        Err(error) => return problem(&error),
    };
    let (user, hash) = found.unzip();
    let right = password_matches(&form.password, hash).await;
    let (Some(user), true) = (user, right) else {
        // The same for a wrong password, an unknown address and a switched-off user.
        let error = "The email address or password is not right.";
        return login_page(StatusCode::UNAUTHORIZED, error);
    };
    app.logins.succeeded(&email);
    start(&app, cookies, &user).await
}

/// Gives the browser a new login cookie.
async fn start<M: WebModel>(app: &App<M>, cookies: CookieJar, user: &User) -> Response {
    let token = token::new_token();
    let now = (app.clock)();
    let ends_at = now + TimeDelta::hours(STAY_LOGGED_IN_HOURS);
    let saved = async {
        // An older login of this browser is not needed any more.
        if let Some(old) = cookies.get(COOKIE) {
            app.database.end_login(&token::hash(old.value())).await?;
        }
        let hash = token::hash(&token);
        app.database.start_login(&hash, user.id, now, ends_at).await
    };
    if let Err(error) = saved.await {
        return problem(&error);
    }
    let cookies = cookies.add(session_cookie(COOKIE.to_string(), token));
    (cookies, Redirect::to(home_of(user))).into_response()
}

#[derive(Deserialize)]
pub struct LogoutForm {
    csrf: String,
}

pub async fn log_out<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Form(form): Form<LogoutForm>,
) -> Response {
    let visitor = match visitor(&app.database, &cookies, (app.clock)()).await {
        Ok(Some(visitor)) => visitor,
        Ok(None) => return Redirect::to("/login").into_response(),
        Err(error) => return problem(&error),
    };
    if !csrf_is_right(&visitor, &form.csrf) {
        return wrong_csrf();
    }
    if let Some(cookie) = cookies.get(COOKIE)
        && let Err(error) = app.database.end_login(&token::hash(cookie.value())).await
    {
        return problem(&error);
    }
    let gone = Cookie::build(COOKIE).path("/").secure(true);
    (cookies.remove(gone), Redirect::to("/login")).into_response()
}

fn password_page(visitor: Visitor, error: String) -> Response {
    let status = match error.is_empty() {
        true => StatusCode::OK,
        false => StatusCode::UNPROCESSABLE_ENTITY,
    };
    let template = PasswordPage {
        csrf: visitor.csrf,
        must_change: visitor.user.must_change,
        home: home_of(&visitor.user),
        email: visitor.user.email,
        error,
    };
    page(status, template)
}

pub async fn password<M: WebModel>(State(app): State<Arc<App<M>>>, cookies: CookieJar) -> Response {
    match visitor(&app.database, &cookies, (app.clock)()).await {
        Ok(Some(visitor)) => password_page(visitor, String::new()),
        Ok(None) => please_log_in(),
        Err(error) => problem(&error),
    }
}

#[derive(Deserialize)]
pub struct PasswordForm {
    csrf: String,
    old: String,
    new: String,
    again: String,
}

pub async fn change_password<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    parts: Parts,
    Form(form): Form<PasswordForm>,
) -> Response {
    let visitor = match visitor(&app.database, &cookies, (app.clock)()).await {
        Ok(Some(visitor)) => visitor,
        Ok(None) => return please_log_in(),
        Err(error) => return problem(&error),
    };
    if !csrf_is_right(&visitor, &form.csrf) {
        return wrong_csrf();
    }
    let email = visitor.user.email.clone();
    if let Err(error) = check_password(&form.new, &email) {
        return password_page(visitor, error);
    }
    if form.new != form.again {
        let error = "The two new passwords are not the same.";
        return password_page(visitor, error.to_string());
    }
    if form.new == form.old {
        let error = "The new password must be different from the old one.";
        return password_page(visitor, error.to_string());
    }
    // Somebody at an open computer could guess here too.
    if !app
        .logins
        .allow(&email, &address_of(&parts), Instant::now())
    {
        let error = "Too many tries. Please wait 15 minutes and try again.";
        return password_page(visitor, error.to_string());
    }
    let hash = match app.database.user_by_email(&email).await {
        Ok(found) => found.map(|(_, hash)| hash),
        Err(error) => return problem(&error),
    };
    if !password_matches(&form.old, hash).await {
        return password_page(visitor, "The old password is not right.".to_string());
    }
    app.logins.succeeded(&email);
    let hash = match hash_password(&form.new).await {
        Ok(hash) => hash,
        Err(error) => return password_page(visitor, error.to_string()),
    };
    if let Err(error) = app.database.change_password(visitor.user.id, &hash).await {
        return problem(&error);
    }
    start(&app, cookies, &visitor.user).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;

    #[test]
    fn the_address_comes_from_the_nearest_proxy() {
        let address = |peer: &str, forwarded: &[&str]| {
            let mut request = Request::builder();
            for value in forwarded {
                request = request.header("x-forwarded-for", *value);
            }
            let (mut parts, ()) = request.body(()).unwrap().into_parts();
            let peer: SocketAddr = peer.parse().unwrap();
            parts.extensions.insert(ConnectInfo(peer));
            address_of(&parts)
        };
        assert_eq!(address("127.0.0.1:5000", &[]), "127.0.0.1");
        assert_eq!(address("127.0.0.1:5000", &["1.1.1.1, 8.8.8.8"]), "8.8.8.8");
        assert_eq!(
            address("127.0.0.1:5000", &["1.1.1.1", "8.8.8.8"]),
            "8.8.8.8"
        );
        // Only a proxy on this computer is believed.
        assert_eq!(address("9.9.9.9:5000", &["8.8.8.8"]), "9.9.9.9");
        let first = address("[2606:4700:1:2::1]:5000", &[]);
        assert_eq!(first, address("[2606:4700:1:2::9]:5000", &[]));
        assert_ne!(first, address("[2606:4700:1:3::1]:5000", &[]));
    }
}
