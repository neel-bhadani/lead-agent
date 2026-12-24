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
use crate::online::Proxy;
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

pub const WRONG_CSRF: &str = "This page is out of date. Please go back, refresh it and try again.";

pub fn wrong_csrf() -> Response {
    (StatusCode::FORBIDDEN, WRONG_CSRF).into_response()
}

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage {
    error: String,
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

fn login_page(status: StatusCode, error: String) -> Response {
    page(status, LoginPage { error })
}

/// What anybody sees who opens a private page without being logged in.
pub fn please_log_in<M: WebModel>(app: &App<M>) -> Response {
    new_login_page(app, StatusCode::UNAUTHORIZED)
}

/// The React page, or the old one if React was not built.
fn new_login_page<M: WebModel>(app: &App<M>, status: StatusCode) -> Response {
    let page = app.frontend.page(status);
    page.unwrap_or_else(|| login_page(status, String::new()))
}

/// What opens after a login. A starting password must be changed first.
pub fn first_page_of(user: &User) -> &'static str {
    match user.must_change {
        true => "/password",
        false => home_of(user),
    }
}

pub fn home_of(user: &User) -> &'static str {
    match user.role {
        Role::Admin => "/admin",
        Role::Owner | Role::Staff => "/dashboard",
    }
}

pub async fn show<M: WebModel>(State(app): State<Arc<App<M>>>, cookies: CookieJar) -> Response {
    match visitor(&app.database, &cookies, (app.clock)()).await {
        Ok(Some(visitor)) => Redirect::to(home_of(&visitor.user)).into_response(),
        Ok(None) => new_login_page(&app, StatusCode::OK),
        Err(error) => problem(&error),
    }
}

/// The network address of the visitor, for the login limits. Everybody can send any header,
/// so only the one of a proxy we trust is believed.
pub fn address_of(proxy: Proxy, parts: &Parts) -> String {
    let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>();
    let peer = peer.map(|info| info.0.ip());
    let address = match (proxy, peer) {
        (Proxy::Railway, peer) => real_ip(parts).or(peer),
        // The proxy of Codespaces runs on this computer. It adds the real address at the
        // end of the header, and what is before it can be made up.
        (Proxy::ThisComputer, Some(peer)) if !peer.is_loopback() => Some(peer),
        (Proxy::ThisComputer, peer) => last_forwarded(parts).or(peer),
    };
    match address {
        // One home gets a whole block of these, so count the block.
        Some(IpAddr::V6(ip)) => format!("{:x?}", &ip.segments()[..4]),
        Some(ip) => ip.to_string(),
        None => String::new(),
    }
}

/// Railway sends exactly one. An IPv4 address can be written as an IPv6 one, and then all of
/// them would look like one block.
fn real_ip(parts: &Parts) -> Option<IpAddr> {
    let mut values = parts.headers.get_all("x-real-ip").iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return None;
    };
    let ip: IpAddr = value.to_str().ok()?.trim().parse().ok()?;
    Some(ip.to_canonical())
}

fn last_forwarded(parts: &Parts) -> Option<IpAddr> {
    let value = parts
        .headers
        .get_all("x-forwarded-for")
        .iter()
        .next_back()?;
    value.to_str().ok()?.rsplit(',').next()?.trim().parse().ok()
}

#[derive(Deserialize)]
pub struct LoginForm {
    email: String,
    password: String,
}

/// Why a login or a new password was not accepted.
pub enum Refused {
    Because {
        status: StatusCode,
        /// The input that is wrong, or "" if it can't be said.
        field: &'static str,
        error: String,
    },
    Problem(StoreError),
}

impl Refused {
    fn new(status: StatusCode, field: &'static str, error: impl Into<String>) -> Self {
        Self::Because {
            status,
            field,
            error: error.into(),
        }
    }

    fn too_many() -> Self {
        let error = "Too many tries. Please wait 15 minutes and try again.";
        Self::new(StatusCode::TOO_MANY_REQUESTS, "", error)
    }
}

impl From<StoreError> for Refused {
    fn from(error: StoreError) -> Self {
        Self::Problem(error)
    }
}

/// Checks an email address and password. For the old form and the API.
pub async fn try_log_in<M: WebModel>(
    app: &App<M>,
    address: &str,
    email: &str,
    password: &str,
) -> Result<User, Refused> {
    let email = email.trim().to_lowercase();
    if !app.logins.allow(&email, address, Instant::now()) {
        return Err(Refused::too_many());
    }
    let found = app.database.user_by_email(&email).await?;
    let (user, hash) = found.filter(|(user, _)| user.active).unzip();
    let right = password_matches(password, hash).await;
    let (Some(user), true) = (user, right) else {
        // The same for a wrong password, an unknown address and a switched-off user.
        let error = "The email address or password is not right.";
        return Err(Refused::new(StatusCode::UNAUTHORIZED, "", error));
    };
    app.logins.succeeded(&email);
    Ok(user)
}

pub async fn log_in<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    parts: Parts,
    Form(form): Form<LoginForm>,
) -> Response {
    match try_log_in(
        &app,
        &address_of(app.proxy, &parts),
        &form.email,
        &form.password,
    )
    .await
    {
        Ok(user) => start_and_open(&app, cookies, &user).await,
        Err(Refused::Because { status, error, .. }) => login_page(status, error),
        Err(Refused::Problem(error)) => problem(&error),
    }
}

/// Gives the browser a new login cookie.
pub async fn start<M: WebModel>(
    app: &App<M>,
    cookies: CookieJar,
    user: &User,
) -> Result<CookieJar, StoreError> {
    let token = token::new_token();
    let now = (app.clock)();
    let ends_at = now + TimeDelta::hours(STAY_LOGGED_IN_HOURS);
    // An older login of this browser is not needed any more.
    if let Some(old) = cookies.get(COOKIE) {
        app.database.end_login(&token::hash(old.value())).await?;
    }
    let hash = token::hash(&token);
    app.database
        .start_login(&hash, user.id, now, ends_at)
        .await?;
    Ok(cookies.add(session_cookie(COOKIE.to_string(), token)))
}

async fn start_and_open<M: WebModel>(app: &App<M>, cookies: CookieJar, user: &User) -> Response {
    match start(app, cookies, user).await {
        Ok(cookies) => (cookies, Redirect::to(home_of(user))).into_response(),
        Err(error) => problem(&error),
    }
}

/// Ends this login in the database and removes the cookie.
pub async fn end<M: WebModel>(app: &App<M>, cookies: CookieJar) -> Result<CookieJar, StoreError> {
    if let Some(cookie) = cookies.get(COOKIE) {
        app.database.end_login(&token::hash(cookie.value())).await?;
    }
    Ok(cookies.remove(Cookie::build(COOKIE).path("/").secure(true)))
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
    match end(&app, cookies).await {
        Ok(cookies) => (cookies, Redirect::to("/login")).into_response(),
        Err(error) => problem(&error),
    }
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
        Ok(Some(visitor)) => {
            let page = app.frontend.page(StatusCode::OK);
            page.unwrap_or_else(|| password_page(visitor, String::new()))
        }
        Ok(None) => please_log_in(&app),
        Err(error) => problem(&error),
    }
}

#[derive(Deserialize)]
pub struct PasswordForm {
    csrf: String,
    #[serde(flatten)]
    passwords: NewPassword,
}

#[derive(Deserialize)]
pub struct NewPassword {
    old: String,
    new: String,
    again: String,
}

/// Checks and saves a new password. For the old form and the API. It ends all logins of
/// the person, so the browser needs a new one after it.
pub async fn try_change<M: WebModel>(
    app: &App<M>,
    user: &User,
    address: &str,
    form: &NewPassword,
) -> Result<(), Refused> {
    let wrong = |field, error: String| Refused::new(StatusCode::UNPROCESSABLE_ENTITY, field, error);
    let email = &user.email;
    check_password(&form.new, email).map_err(|error| wrong("new", error))?;
    if form.new != form.again {
        let error = "The two new passwords are not the same.";
        return Err(wrong("again", error.to_string()));
    }
    if form.new == form.old {
        let error = "The new password must be different from the old one.";
        return Err(wrong("new", error.to_string()));
    }
    // Somebody at an open computer could guess here too.
    if !app.logins.allow(email, address, Instant::now()) {
        return Err(Refused::too_many());
    }
    let hash = app.database.user_by_email(email).await?;
    if !password_matches(&form.old, hash.map(|(_, hash)| hash)).await {
        return Err(wrong("old", "The old password is not right.".to_string()));
    }
    app.logins.succeeded(email);
    let hash = hash_password(&form.new).await;
    let hash = hash.map_err(|error| wrong("", error.to_string()))?;
    app.database.change_password(user.id, &hash).await?;
    Ok(())
}

pub async fn change_password<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    parts: Parts,
    Form(form): Form<PasswordForm>,
) -> Response {
    let visitor = match visitor(&app.database, &cookies, (app.clock)()).await {
        Ok(Some(visitor)) => visitor,
        Ok(None) => return please_log_in(&app),
        Err(error) => return problem(&error),
    };
    if !csrf_is_right(&visitor, &form.csrf) {
        return wrong_csrf();
    }
    match try_change(
        &app,
        &visitor.user,
        &address_of(app.proxy, &parts),
        &form.passwords,
    )
    .await
    {
        Ok(()) => start_and_open(&app, cookies, &visitor.user).await,
        Err(Refused::Because { error, .. }) => password_page(visitor, error),
        Err(Refused::Problem(error)) => problem(&error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;

    /// The visitor's address for a request from `peer` with these headers.
    fn address(proxy: Proxy, peer: &str, headers: &[(&str, &str)]) -> String {
        let mut request = Request::builder();
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let (mut parts, ()) = request.body(()).unwrap().into_parts();
        let peer: SocketAddr = peer.parse().unwrap();
        parts.extensions.insert(ConnectInfo(peer));
        address_of(proxy, &parts)
    }

    #[test]
    fn the_address_comes_from_the_nearest_proxy() {
        let address = |peer: &str, forwarded: &[&str]| {
            let headers: Vec<_> = forwarded.iter().map(|v| ("x-forwarded-for", *v)).collect();
            address(Proxy::ThisComputer, peer, &headers)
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

    #[test]
    fn without_the_setting_x_real_ip_is_never_believed() {
        let made_up = [("x-real-ip", "8.8.8.8")];
        for (peer, expected) in [("127.0.0.1:5000", "127.0.0.1"), ("9.9.9.9:5000", "9.9.9.9")] {
            assert_eq!(address(Proxy::ThisComputer, peer, &made_up), expected);
        }
        let both = [("x-real-ip", "8.8.8.8"), ("x-forwarded-for", "1.1.1.1")];
        let found = address(Proxy::ThisComputer, "127.0.0.1:5000", &both);
        assert_eq!(found, "1.1.1.1");
    }

    #[test]
    fn on_railway_only_x_real_ip_is_believed() {
        // Railway's own machines have such an address.
        const EDGE: &str = "100.64.0.2:5000";
        let address = |headers: &[(&str, &str)]| address(Proxy::Railway, EDGE, headers);
        assert_eq!(address(&[("x-real-ip", "8.8.8.8")]), "8.8.8.8");
        assert_eq!(address(&[("x-real-ip", "::ffff:8.8.8.8")]), "8.8.8.8");
        // Two people at different addresses stay apart, and a made-up header changes nothing.
        let forwarded = ("x-forwarded-for", "1.1.1.1");
        assert_eq!(address(&[("x-real-ip", "8.8.4.4"), forwarded]), "8.8.4.4");
        // Missing or wrong: the address of the connection.
        for wrong in [
            &[][..],
            &[forwarded],
            &[("x-real-ip", "")],
            &[("x-real-ip", "unknown")],
            &[("x-real-ip", "8.8.8.8, 1.1.1.1")],
            &[("x-real-ip", "8.8.8.8:80")],
            &[("x-real-ip", "8.8.8.8"), ("x-real-ip", "1.1.1.1")],
        ] {
            assert_eq!(address(wrong), "100.64.0.2", "{wrong:?}");
        }
    }
}
