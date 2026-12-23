//! The website: turns HTTP requests into calls to `ChatService` and back.
//! Like routes/web.php and a controller in Laravel.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use askama::Template;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router, extract::Request};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use chrono::{NaiveDate, NaiveDateTime};
use serde::Deserialize;
use serde_json::json;

use crate::agent::AgentReply;
use crate::chat::{ChatError, ChatService, RecentTimes, lock};
use crate::connector::ConnectionStore;
use crate::dashboard::{self, Dashboard};
use crate::llm::ChatModel;
use crate::store::{LeadStore, PropertyStore, Sender, SessionStore, SettingsStore, StoreError};
use crate::token;
use crate::{connection_page, properties_page, settings_page};

/// The `__Host-` start makes browsers insist on HTTPS and this exact website.
const CHAT_COOKIE: &str = "__Host-chat";
/// For all visitors together. Without it, a script could skip the message limit
/// by asking for a new cookie each time.
const MAX_NEW_VISITORS_PER_MINUTE: usize = 30;
/// Far more than the longest allowed message needs.
const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// Many long FAQs in Hindi need much more, because of how forms are sent.
const MAX_SETTINGS_BYTES: usize = 512 * 1024;

/// Only our own files may run or load. Even if some unsafe text got into a page,
/// the browser would refuse to run it as a script.
const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'self'; \
style-src 'self'; connect-src 'self'; form-action 'self'; base-uri 'none'; \
frame-ancestors 'none'";

/// Short names for what every page function below needs.
pub trait WebModel: ChatModel + Clone + 'static {}
impl<T: ChatModel + Clone + 'static> WebModel for T {}
pub trait WebStore:
    LeadStore + SettingsStore + PropertyStore + SessionStore + ConnectionStore + Clone + 'static
{
}
impl<T> WebStore for T where
    T: LeadStore + SettingsStore + PropertyStore + SessionStore + ConnectionStore + Clone + 'static
{
}

/// Everything the pages need. Shared by all requests, unlike in PHP.
pub struct App<M, S> {
    pub chat: ChatService<M, S>,
    /// None if DASHBOARD_PASSWORD is not set.
    pub dashboard: Option<Dashboard>,
    new_visitors: Mutex<RecentTimes>,
}

pub fn router<M, S>(chat: ChatService<M, S>, dashboard: Option<Dashboard>) -> Router
where
    M: WebModel,
    S: WebStore,
{
    let mut routes = Router::new()
        .route("/", get(chat_page::<M, S>))
        .route("/brand.css", get(brand_css::<M, S>))
        .route(
            "/style.css",
            get(|| async { file(CSS, include_str!("../static/style.css")) }),
        )
        .route(
            "/chat.css",
            get(|| async { file(CSS, include_str!("../static/chat.css")) }),
        )
        .route(
            "/chat.js",
            get(|| async { file(JS, include_str!("../static/chat.js")) }),
        )
        .route("/session", post(start_session::<M, S>))
        .route(
            "/messages",
            get(show_messages::<M, S>).post(send_message::<M, S>),
        );
    // Without a password these pages don't exist at all.
    if dashboard.is_some() {
        routes = routes
            .route(
                "/dashboard.css",
                get(|| async { file(CSS, include_str!("../static/dashboard.css")) }),
            )
            .route(
                "/dashboard.js",
                get(|| async { file(JS, include_str!("../static/dashboard.js")) }),
            )
            .route("/dashboard", get(dashboard::overview::<M, S>))
            .route("/dashboard/leads", get(dashboard::leads::<M, S>))
            .route("/dashboard/leads/{id}", get(dashboard::lead::<M, S>))
            .route("/dashboard/visits", get(dashboard::visits::<M, S>))
            .route("/dashboard/alerts", get(dashboard::alerts::<M, S>))
            .route(
                "/dashboard/alerts/{id}/done",
                post(dashboard::alert_done::<M, S>),
            )
            .route(
                "/dashboard/properties",
                get(properties_page::list::<M, S>).post(properties_page::create::<M, S>),
            )
            .route(
                "/dashboard/properties/new",
                get(properties_page::new::<M, S>),
            )
            .route(
                "/dashboard/properties/{id}",
                get(properties_page::edit::<M, S>).post(properties_page::update::<M, S>),
            )
            .route(
                "/dashboard/properties/features",
                get(properties_page::features::<M, S>).post(properties_page::add_feature::<M, S>),
            )
            .route(
                "/dashboard/properties/features/{id}",
                post(properties_page::update_feature::<M, S>),
            )
            .route(
                "/dashboard/connection",
                get(connection_page::show::<M, S>).post(connection_page::save::<M, S>),
            )
            .route(
                "/dashboard/connection/sync",
                post(connection_page::sync_now::<M, S>),
            )
            .route(
                "/dashboard/connection/retry",
                post(connection_page::try_again::<M, S>),
            )
            .route(
                "/dashboard/settings",
                get(settings_page::show::<M, S>)
                    .post(settings_page::save::<M, S>)
                    .layer(DefaultBodyLimit::max(MAX_SETTINGS_BYTES)),
            )
            .route("/dashboard/login", post(dashboard::log_in::<M, S>))
            .route("/dashboard/logout", post(dashboard::log_out::<M, S>));
    }

    routes
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
        .layer(middleware::from_fn(refuse_other_websites))
        .layer(middleware::from_fn(add_security_headers))
        .with_state(Arc::new(App {
            chat,
            dashboard,
            new_visitors: Mutex::default(),
        }))
}

const CSS: &str = "text/css; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";

fn file(kind: &'static str, content: impl IntoResponse) -> impl IntoResponse {
    // Our content type replaces the plain text one that a string gets by itself.
    let mut response = content.into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    response
}

#[derive(Template)]
#[template(path = "chat.html")]
struct ChatPage {
    brand: String,
    initial: char,
    agent_name: String,
    welcome: String,
}

async fn chat_page<M: WebModel, S: WebStore>(State(app): State<Arc<App<M, S>>>) -> Response {
    let settings = match app.chat.store.settings().await {
        Ok(settings) => settings,
        Err(error) => return dashboard::problem(&error),
    };
    let template = ChatPage {
        initial: settings.initial(),
        brand: settings.builder_name,
        agent_name: settings.agent_name,
        welcome: settings.welcome_message,
    };
    dashboard::page(StatusCode::OK, template)
}

/// The builder's main colour.
async fn brand_css<M: WebModel, S: WebStore>(State(app): State<Arc<App<M, S>>>) -> Response {
    match app.chat.store.settings().await {
        Ok(settings) => file(CSS, settings.css()).into_response(),
        Err(error) => dashboard::problem(&error),
    }
}

/// CSRF protection for every form and button. Browsers say in this header where a
/// request came from, and a page can't fake it. Dashboard forms also have a token.
pub async fn refuse_other_websites(request: Request, next: Next) -> Response {
    let from = request.headers().get("sec-fetch-site");
    let from_us = from.is_none_or(|from| from == "same-origin" || from == "none");
    if request.method() == Method::POST && !from_us {
        return (
            StatusCode::FORBIDDEN,
            "This request came from another website.",
        )
            .into_response();
    }
    next.run(request).await
}

/// Runs around every request, like middleware in Laravel.
pub async fn add_security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    for (name, value) in [
        (header::CONTENT_SECURITY_POLICY, CONTENT_SECURITY_POLICY),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        // Chats and leads are private, so browsers must not keep copies.
        (header::CACHE_CONTROL, "no-store"),
    ] {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    response
}

/// A cookie that scripts can't read and that goes away when the browser closes.
pub fn session_cookie(name: &'static str, token: String) -> Cookie<'static> {
    Cookie::build((name, token))
        .path("/")
        .http_only(true)
        .secure(true)
        .same_site(SameSite::Lax)
        .build()
}

/// The only place that decides which lead a browser is. It uses nothing but the
/// secret cookie, so a visitor can't ask for another lead.
async fn current_lead<S: SessionStore>(
    store: &S,
    cookies: &CookieJar,
) -> Result<Option<u32>, StoreError> {
    match cookies.get(CHAT_COOKIE) {
        Some(cookie) => store.lead_for_session(&token::hash(cookie.value())).await,
        None => Ok(None),
    }
}

/// Called by the page just before a message is sent. A new browser gets a new
/// lead and a cookie; a known browser keeps its own.
async fn start_session<M, S>(
    State(app): State<Arc<App<M, S>>>,
    cookies: CookieJar,
) -> Result<Response, WebError>
where
    M: WebModel,
    S: WebStore,
{
    let store = &app.chat.store;
    if current_lead(store, &cookies).await?.is_some() {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    if !lock(&app.new_visitors).allow(MAX_NEW_VISITORS_PER_MINUTE, Instant::now()) {
        eprintln!("Too many new visitors this minute.");
        return Err(ChatError::Unavailable.into());
    }

    let token = token::new_token();
    store
        .start_session(&token::hash(&token), (app.chat.clock)())
        .await?;
    let cookies = cookies.add(session_cookie(CHAT_COOKIE, token));
    Ok((StatusCode::NO_CONTENT, cookies).into_response())
}

async fn show_messages<M, S>(
    State(app): State<Arc<App<M, S>>>,
    cookies: CookieJar,
) -> Result<Response, WebError>
where
    M: WebModel,
    S: WebStore,
{
    let Some(lead_id) = current_lead(&app.chat.store, &cookies).await? else {
        return Ok(Json(json!({ "messages": [], "pending": false })).into_response());
    };
    let messages = app.chat.history(lead_id).await?;
    let today = (app.chat.clock)().date();
    let list: Vec<_> = messages
        .iter()
        .map(|saved| {
            let message = &saved.message;
            let answered = messages
                .iter()
                .any(|m| m.message.reply_to == Some(saved.id));
            json!({
                "id": message.client_id,
                "from": match message.sender { Sender::Buyer => "buyer", Sender::Ai => "ai" },
                "text": message.text,
                "time": short_time(message.sent_at, today),
                "answered": answered,
                "cards": message.cards,
            })
        })
        .collect();
    let pending = app.chat.has_pending_visit(lead_id).await?;
    Ok(Json(json!({ "messages": list, "pending": pending })).into_response())
}

fn reply_json(reply: &AgentReply) -> serde_json::Value {
    json!({
        "text": reply.text,
        "time": short_time(reply.sent_at, reply.sent_at.date()),
        "cards": reply.cards,
    })
}

/// Today's messages show only the time.
fn short_time(at: NaiveDateTime, today: NaiveDate) -> String {
    let format = if at.date() == today {
        "%H:%M"
    } else {
        "%-d %b, %H:%M"
    };
    at.format(format).to_string()
}

#[derive(Deserialize)]
struct NewMessage {
    /// Made by the page. A retry sends the same id again.
    id: String,
    text: String,
}

async fn send_message<M, S>(
    State(app): State<Arc<App<M, S>>>,
    cookies: CookieJar,
    Json(message): Json<NewMessage>,
) -> Result<Response, WebError>
where
    M: WebModel,
    S: WebStore,
{
    let lead_id = current_lead(&app.chat.store, &cookies)
        .await?
        .ok_or(WebError::NoSession)?;
    let reply = app.chat.send(lead_id, &message.text, &message.id).await?;
    let pending = app.chat.has_pending_visit(lead_id).await?;
    Ok(Json(json!({ "reply": reply_json(&reply), "pending": pending })).into_response())
}

/// A problem, turned into a status code and a friendly message for the page.
pub enum WebError {
    Chat(ChatError),
    NoSession,
}

impl From<ChatError> for WebError {
    fn from(error: ChatError) -> Self {
        Self::Chat(error)
    }
}

impl From<StoreError> for WebError {
    fn from(error: StoreError) -> Self {
        eprintln!("{error}"); // the real problem is only for us
        Self::Chat(ChatError::Unavailable)
    }
}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            Self::NoSession => (
                StatusCode::UNAUTHORIZED,
                "Your browser didn't keep our cookie. Please allow cookies and try again."
                    .to_string(),
            ),
            Self::Chat(error) => {
                let status = match error {
                    ChatError::Empty | ChatError::TooLong | ChatError::BadMessageId => {
                        StatusCode::BAD_REQUEST
                    }
                    ChatError::TooFast => StatusCode::TOO_MANY_REQUESTS,
                    ChatError::StillReplying => StatusCode::CONFLICT,
                    ChatError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
                };
                (status, error.to_string())
            }
        };
        (status, Json(json!({ "error": message }))).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::MAX_MESSAGE_CHARS;
    use crate::chat::testing::{FakeAi, fixed_time};
    use crate::connector::Connector;
    use crate::crm::Crm;
    use crate::fake_crm::testing::{KEY, Running, connection};
    use crate::sqlite::SqliteStore;
    use crate::sqlite::testing::{open_in, temp_dir};
    use crate::store::{self, Contact, Requirements};
    use axum::body::{Body, to_bytes};
    use serde_json::Value;
    use tempfile::TempDir;
    use tower::ServiceExt;

    const PASSWORD: &str = "fake-test-password";

    /// The website with a fake AI and its own temporary database.
    struct Site {
        router: Router,
        store: SqliteStore,
        ai: FakeAi,
        _dir: TempDir,
    }

    struct Answer {
        status: StatusCode,
        /// The Set-Cookie header, or "" if there was none.
        set_cookie: String,
        headers: axum::http::HeaderMap,
        body: String,
    }

    impl Answer {
        /// The part of Set-Cookie that a browser sends back.
        fn cookie(&self) -> String {
            self.set_cookie.split(';').next().unwrap().to_string()
        }
    }

    async fn site_with(password: Option<&str>) -> Site {
        let dir = temp_dir();
        let store = open_in(&dir).await;
        let ai = FakeAi::new();
        let chat = ChatService::new(
            ai.clone(),
            Connector::new(store.clone(), Crm::new(Some(KEY)).unwrap(), fixed_time),
            fixed_time,
        );
        Site {
            router: router(chat, Dashboard::new(password)),
            store,
            ai,
            _dir: dir,
        }
    }

    async fn site() -> Site {
        site_with(Some(PASSWORD)).await
    }

    impl Site {
        async fn request(
            &self,
            method: &str,
            path: &str,
            cookie: &str,
            kind: &str,
            body: String,
        ) -> Answer {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("cookie", cookie)
                .header("content-type", kind)
                .body(Body::from(body))
                .unwrap();
            let response = self.router.clone().oneshot(request).await.unwrap();
            let headers = response.headers().clone();
            let set_cookie = headers.get("set-cookie");
            Answer {
                status: response.status(),
                set_cookie: set_cookie.map_or("", |c| c.to_str().unwrap()).to_string(),
                body: String::from_utf8(
                    to_bytes(response.into_body(), 1_000_000)
                        .await
                        .unwrap()
                        .into(),
                )
                .unwrap(),
                headers,
            }
        }

        async fn get(&self, path: &str, cookie: &str) -> Answer {
            self.request("GET", path, cookie, "", String::new()).await
        }

        /// Opens the chat in a new browser and returns its cookie.
        async fn new_visitor(&self) -> String {
            let answer = self
                .request("POST", "/session", "", "", String::new())
                .await;
            assert_eq!(answer.status, StatusCode::NO_CONTENT);
            answer.cookie()
        }

        async fn say(&self, cookie: &str, text: &str) -> Answer {
            self.say_with_id(cookie, text, &token::new_token()).await
        }

        async fn say_with_id(&self, cookie: &str, text: &str, id: &str) -> Answer {
            let body = json!({ "id": id, "text": text }).to_string();
            self.request("POST", "/messages", cookie, "application/json", body)
                .await
        }

        /// The CSRF token from the hidden field in the dashboard's forms.
        async fn csrf(&self, cookie: &str) -> String {
            let page = self.get("/dashboard", cookie).await.body;
            let start = page.find("name=\"csrf\" value=\"").unwrap() + 19;
            page[start..start + 64].to_string()
        }

        async fn submit(&self, path: &str, cookie: &str, body: String) -> Answer {
            let kind = "application/x-www-form-urlencoded";
            self.request("POST", path, cookie, kind, body).await
        }

        async fn log_in(&self, password: &str) -> Answer {
            let kind = "application/x-www-form-urlencoded";
            let body = format!("password={password}");
            self.request("POST", "/dashboard/login", "", kind, body)
                .await
        }
    }

    // The chat

    #[tokio::test]
    async fn the_chat_page_opens_and_says_it_is_an_ai() {
        let site = site().await;

        let page = site.get("/", "").await;

        assert_eq!(page.status, StatusCode::OK);
        assert!(page.body.contains("AI assistant"));
        let policy = page.headers["content-security-policy"].to_str().unwrap();
        assert!(policy.contains("script-src 'self'"));
        assert!(!policy.contains("unsafe"));
        assert_eq!(site.get("/chat.js", "").await.status, StatusCode::OK);
        assert_eq!(site.get("/style.css", "").await.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn the_cookie_is_random_and_protected() {
        let site = site().await;
        let new = || site.request("POST", "/session", "", "", String::new());

        let (first, second) = (new().await, new().await);

        assert_ne!(first.cookie(), second.cookie());
        assert_eq!(first.cookie().len(), "__Host-chat=".len() + 64);
        for part in ["HttpOnly", "Secure", "SameSite=Lax", "Path=/"] {
            assert!(first.set_cookie.contains(part), "{part} is missing");
        }
        assert!(!first.set_cookie.contains("Max-Age"));

        // The database must hold only the hash, never the cookie itself.
        let token = first.cookie().replace("__Host-chat=", "");
        assert_eq!(site.store.lead_for_session(&token).await, Ok(None));
    }

    #[tokio::test]
    async fn a_known_browser_keeps_its_lead_and_its_chat() {
        let site = site().await;
        let cookie = site.new_visitor().await;
        assert_eq!(site.say(&cookie, "Hello").await.status, StatusCode::OK);

        let again = site
            .request("POST", "/session", &cookie, "", String::new())
            .await;

        assert_eq!(again.set_cookie, "");
        assert_eq!(site.store.count("SELECT COUNT(*) FROM leads").await, 2);
        let history = site.get("/messages", &cookie).await.body;
        let history: Value = serde_json::from_str(&history).unwrap();
        assert_eq!(history["messages"].as_array().unwrap().len(), 2);
        assert_eq!(history["messages"][0]["text"], "Hello");
        assert_eq!(history["messages"][0]["answered"], true);
        assert_eq!(history["messages"][0]["time"], "14:30");
        assert_eq!(history["messages"][1]["text"], "You said: Hello");
    }

    #[tokio::test]
    async fn two_visitors_cannot_see_each_others_data() {
        let site = site().await;
        let first = site.new_visitor().await;
        let second = site.new_visitor().await;

        site.say(&first, "My secret plan").await;
        for text in ["save", "contact", "search", "propose"] {
            assert_eq!(site.say(&first, text).await.status, StatusCode::OK);
        }
        let answer = site.say(&second, "Hello").await;

        // Not on the second visitor's page...
        assert!(answer.body.contains("You said: Hello"));
        let history = site.get("/messages", &second).await.body;
        assert!(history.contains("Hello") && !history.contains("secret"));
        assert!(!history.contains("Green Heights") && history.contains("\"pending\":false"));
        // ...not in what the AI was told about them...
        let seen = lock(&site.ai.seen).clone();
        assert!(seen[seen.len() - 2].contains("Secret Area"));
        let last = seen.last().unwrap();
        for private in [
            "Secret Area",
            "secret plan",
            "Asha",
            "9800000000",
            "Green Heights",
        ] {
            assert!(!last.contains(private), "{private} was shared");
        }
        // ...and nothing was saved on them or on the terminal chat's lead.
        let areas: Vec<_> = site
            .store
            .all_leads()
            .await
            .unwrap()
            .into_iter()
            .map(|lead| lead.requirements.area)
            .collect();
        assert_eq!(areas, [None, Some("Secret Area".to_string()), None]);
    }

    #[tokio::test]
    async fn a_missing_or_made_up_cookie_opens_nobodys_chat() {
        let site = site().await;
        let real = site.new_visitor().await;
        site.say(&real, "My secret plan").await;

        for cookie in ["", "__Host-chat=1", "__Host-chat=", "chat=2"] {
            let history = site.get("/messages", cookie).await;
            assert_eq!(history.body, r#"{"messages":[],"pending":false}"#);
            let answer = site.say(cookie, "Hello").await;
            assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
        }
    }

    #[tokio::test]
    async fn problems_have_a_friendly_message_and_no_technical_details() {
        let site = site().await;
        let cookie = site.new_visitor().await;

        let long = site.say(&cookie, &"a".repeat(MAX_MESSAGE_CHARS + 1)).await;
        assert_eq!(long.status, StatusCode::BAD_REQUEST);
        assert!(long.body.contains("too long"));

        let failed = site.say(&cookie, "fail").await;
        assert_eq!(failed.status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(failed.body.contains("try again in a few minutes"));
        assert!(!failed.body.contains("GEMINI"));

        for _ in 0..9 {
            site.say(&cookie, "Hi").await;
        }
        let fast = site.say(&cookie, "Hi").await;
        assert_eq!(fast.status, StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn huge_requests_are_refused() {
        let site = site().await;
        let cookie = site.new_visitor().await;

        let answer = site.say(&cookie, &"a".repeat(MAX_REQUEST_BYTES)).await;

        assert_eq!(answer.status, StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn new_visitors_per_minute_are_limited() {
        let site = site().await;
        for _ in 0..MAX_NEW_VISITORS_PER_MINUTE {
            site.new_visitor().await;
        }

        let answer = site
            .request("POST", "/session", "", "", String::new())
            .await;

        assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(answer.set_cookie, "");
    }

    // The dashboard

    #[tokio::test]
    async fn the_dashboard_is_off_without_a_password() {
        for password in [None, Some(""), Some("  ")] {
            let site = site_with(password).await;
            assert_eq!(
                site.get("/dashboard", "").await.status,
                StatusCode::NOT_FOUND
            );
            assert_eq!(site.log_in("").await.status, StatusCode::NOT_FOUND);
        }
    }

    #[tokio::test]
    async fn the_dashboard_needs_the_right_password() {
        let site = site().await;
        let visitor = site.new_visitor().await;

        for cookie in ["", "__Host-dashboard=1", &visitor] {
            let page = site.get("/dashboard", cookie).await;
            assert_eq!(page.status, StatusCode::UNAUTHORIZED);
            assert!(!page.body.contains("Test Buyer"));
        }
        let wrong = site.log_in("wrong").await;
        assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
        assert_eq!(wrong.set_cookie, "");

        let right = site.log_in(PASSWORD).await;
        assert_eq!(right.status, StatusCode::SEE_OTHER);
        let page = site.get("/dashboard", &right.cookie()).await;
        assert_eq!(page.status, StatusCode::OK);
        assert!(page.body.contains("Test Buyer"));
    }

    #[tokio::test]
    async fn logging_out_ends_the_dashboard_session() {
        let site = site().await;
        let cookie = site.log_in(PASSWORD).await.cookie();

        let csrf = site.csrf(&cookie).await;
        site.submit("/dashboard/logout", &cookie, format!("csrf={csrf}"))
            .await;

        let page = site.get("/dashboard", &cookie).await;
        assert_eq!(page.status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn password_guessing_is_limited() {
        let site = site().await;
        for _ in 0..dashboard::MAX_LOGINS_PER_MINUTE {
            site.log_in("wrong").await;
        }

        let answer = site.log_in(PASSWORD).await;

        assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(answer.set_cookie, "");
    }

    #[tokio::test]
    async fn the_dashboard_shows_buyer_text_as_text_not_html() {
        let site = site().await;
        let bad = "<script>alert(1)</script>";
        let cookie = site.new_visitor().await;
        site.say(&cookie, bad).await;
        let wants = Requirements {
            kind: None,
            area: Some(bad.to_string()),
            bhk: Some(2),
            budget: Some(8_845_000),
        };
        site.store.save_requirements(2, &wants).await.unwrap();
        let contact = Contact {
            name: Some(bad.to_string()),
            phone: Some("+919800000000".to_string()),
        };
        site.store.save_contact(2, &contact).await.unwrap();
        site.store
            .run_sql(
                "INSERT INTO alerts (lead_id, reason, summary, created_at)
                 VALUES (2, 'upset', '<img src=x onerror=alert(1)>', '2026-12-22T14:30:00')",
            )
            .await;
        site.store
            .run_sql(
                "INSERT INTO site_visits (lead_id, project_id, visit_date, visit_time)
                 VALUES (2, 1, '2026-12-23', '16:30:00')",
            )
            .await;
        let cookie = site.log_in(PASSWORD).await.cookie();

        for path in [
            "/dashboard",
            "/dashboard/leads?q=%3Cscript%3Ealert(1)&area=%22%3E%3Cimg",
            "/dashboard/leads",
            "/dashboard/leads/2",
            "/dashboard/visits",
            "/dashboard/alerts",
        ] {
            let page = site.get(path, &cookie).await;
            assert_eq!(page.status, StatusCode::OK, "{path}");
            assert!(!page.body.contains("<script>"), "{path}");
            assert!(!page.body.contains("<img"), "{path}");
        }
        let page = site.get("/dashboard/leads/2", &cookie).await.body;
        assert!(page.contains("alert(1)")); // still readable, only made harmless
        assert!(page.contains("₹88.45 lakh"));
        assert!(page.contains("+919800000000"));
        assert!(page.contains("Demo Green Heights"));
    }

    #[tokio::test]
    async fn every_dashboard_page_needs_a_login() {
        let site = site().await;
        for path in [
            "",
            "/leads",
            "/leads/1",
            "/visits",
            "/alerts",
            "/properties",
            "/properties/new",
            "/properties/1",
            "/properties/features",
            "/settings",
            "/connection",
        ] {
            let page = site.get(&format!("/dashboard{path}"), "").await;
            assert_eq!(page.status, StatusCode::UNAUTHORIZED, "{path}");
            assert!(!page.body.contains("Test Buyer"));
        }
    }

    #[tokio::test]
    async fn marking_an_alert_as_done_needs_the_csrf_token() {
        let site = site().await;
        site.store
            .run_sql(
                "INSERT INTO alerts (lead_id, reason, summary, created_at)
                 VALUES (1, 'upset', 'Waited too long.', '2026-12-22T14:30:00')",
            )
            .await;
        let cookie = site.log_in(PASSWORD).await.cookie();
        let other = site.log_in(PASSWORD).await.cookie();
        let path = "/dashboard/alerts/1/done";
        let done = "SELECT COUNT(*) FROM alerts WHERE done_at IS NOT NULL";

        let others_token = format!("csrf={}", site.csrf(&other).await);
        for body in ["csrf=".to_string(), "csrf=wrong".to_string(), others_token] {
            let answer = site.submit(path, &cookie, body).await;
            assert_eq!(answer.status, StatusCode::FORBIDDEN);
        }
        let token = format!("csrf={}", site.csrf(&cookie).await);
        let answer = site.submit(path, "", token.clone()).await; // not logged in
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
        assert_eq!(site.store.count(done).await, 0);

        let answer = site.submit(path, &cookie, token).await;
        assert_eq!(answer.status, StatusCode::SEE_OTHER);
        assert_eq!(site.store.count(done).await, 1);
    }

    #[tokio::test]
    async fn posts_from_other_websites_are_refused() {
        let site = site().await;
        for (from, status) in [
            ("cross-site", StatusCode::FORBIDDEN),
            ("same-site", StatusCode::FORBIDDEN),
            ("same-origin", StatusCode::NO_CONTENT),
        ] {
            let request = Request::builder()
                .method("POST")
                .uri("/session")
                .header("sec-fetch-site", from)
                .body(Body::empty())
                .unwrap();
            let response = site.router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), status, "{from}");
        }
    }

    // Cards, booking and retries, through the website

    #[tokio::test]
    async fn search_results_come_back_as_cards_and_stay_after_a_reload() {
        let site = site().await;
        let cookie = site.new_visitor().await;

        let answer = site.say(&cookie, "search").await.body;

        let answer: Value = serde_json::from_str(&answer).unwrap();
        let cards = json!([{
            "card": "property",
            "name": "Demo Green Heights",
            "area": "Baner",
            "kind": "Flat",
            "bhk": "2 BHK",
            "price": "₹85 lakh",
            "size": null,
            "possession": null,
            "features": []
        }]);
        assert_eq!(answer["reply"]["cards"], cards);
        let history = site.get("/messages", &cookie).await.body;
        let history: Value = serde_json::from_str(&history).unwrap();
        assert_eq!(history["messages"][1]["cards"], cards);
    }

    #[tokio::test]
    async fn closest_options_are_cards_that_say_how_they_differ() {
        let site = site().await;
        let cookie = site.new_visitor().await;

        let answer = site.say(&cookie, "no match").await.body;

        let answer: Value = serde_json::from_str(&answer).unwrap();
        let cards = answer["reply"]["cards"].as_array().unwrap();
        assert_eq!(cards[0]["name"], "Demo Lake View");
        assert_eq!(cards[0]["differences"], json!(["In another area: Wakad"]));
        let price = "₹5 lakh above your budget";
        assert_eq!(cards[1]["differences"][1], price);
        // The area that the AI typed is on no card.
        assert!(!answer["reply"]["cards"].to_string().contains("<b>"));
    }

    #[tokio::test]
    async fn a_visit_is_booked_only_after_a_yes_and_a_contact() {
        let site = site().await;
        let cookie = site.new_visitor().await;
        let visits = async || site.store.count("SELECT COUNT(*) FROM site_visits").await;

        let answer = site.say(&cookie, "propose").await.body;
        assert!(answer.contains("\"cards\":[]") && answer.contains("\"pending\":false")); // no phone

        site.say(&cookie, "contact").await;
        let answer = site.say(&cookie, "propose and book").await.body;
        assert!(answer.contains("pending_visit") && answer.contains("\"pending\":true"));
        assert_eq!(visits().await, 0); // same message

        let answer = site.say(&cookie, "book").await.body;
        assert_eq!(visits().await, 1);
        assert!(answer.contains("\"pending\":false"));
    }

    #[tokio::test]
    async fn trying_again_with_the_same_id_adds_nothing() {
        let site = site().await;
        let cookie = site.new_visitor().await;
        let count = async || site.store.count("SELECT COUNT(*) FROM messages").await;

        for _ in 0..2 {
            let failed = site.say_with_id(&cookie, "fail", "a").await;
            assert_eq!(failed.status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(count().await, 1);
        }
        let first = site.say_with_id(&cookie, "Hello", "b").await;
        let again = site.say_with_id(&cookie, "Hello", "b").await;
        assert_eq!(first.body, again.body);
        assert_eq!(count().await, 3);

        // Another visitor may use the same id and gets only their own chat.
        let other = site.new_visitor().await;
        let answer = site.say_with_id(&other, "Namaste", "b").await;
        assert!(answer.body.contains("You said: Namaste"));
    }

    // Settings and properties

    /// Turns inputs into the text that a browser sends for a form.
    fn encode(inputs: &[(&str, &str)]) -> String {
        let encode = |text: &str| -> String {
            text.bytes()
                .map(|byte| match byte {
                    b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' => (byte as char).to_string(),
                    _ => format!("%{byte:02X}"),
                })
                .collect()
        };
        let pairs: Vec<_> = inputs
            .iter()
            .map(|(name, value)| format!("{}={}", encode(name), encode(value)))
            .collect();
        pairs.join("&")
    }

    /// The Settings form with everything filled in. `changes` replace single inputs.
    fn settings_form(csrf: &str, changes: &[(&str, &str)]) -> String {
        let mut inputs = vec![
            ("csrf", csrf),
            ("builder_name", "Test Builders"),
            ("main_colour", "#1d4e89"),
            ("agent_name", "Tara"),
            ("welcome_message", "Namaste! How can I help?"),
            ("tone", "formal"),
            ("languages", "English\nMarathi"),
            ("locations", "Baner"),
            ("buyer_questions", "When do you want to move in?"),
            ("visit_day", "0"),
            ("visit_day", "3"),
            ("visit_from", "11:00"),
            ("visit_to", "17:00"),
            ("holiday", "2026-12-25"),
            ("holiday", ""),
            ("contact_name", "Ravi Test"),
            ("contact_phone", "98000 00099"),
            ("faq_question", "Do you have a loan desk?"),
            ("faq_answer", "Yes, at the site office."),
        ];
        for (name, value) in changes {
            inputs.retain(|(input, _)| input != name);
            inputs.push((name, value));
        }
        encode(&inputs)
    }

    #[tokio::test]
    async fn saved_settings_apply_at_once() {
        let site = site().await;
        let visitor = site.new_visitor().await;
        site.say(&visitor, "contact").await;
        let cookie = site.log_in(PASSWORD).await.cookie();
        let csrf = site.csrf(&cookie).await;

        let answer = site
            .submit("/dashboard/settings", &cookie, settings_form(&csrf, &[]))
            .await;
        assert_eq!(answer.status, StatusCode::SEE_OTHER);

        let saved = site.store.settings().await.unwrap();
        assert_eq!(saved.languages, ["English", "Marathi"]);
        assert_eq!(saved.day_names(), ["Monday", "Thursday"]);
        assert_eq!(saved.holidays.len(), 1);
        assert_eq!(saved.alert_contacts[0].phone, "+919800000099");

        // The same running server uses them for the page, the AI and the checks.
        let page = site.get("/", "").await.body;
        for part in ["Test Builders", "Tara", "Namaste!", "AI assistant"] {
            assert!(page.contains(part), "{part} is missing");
        }
        assert!(site.get("/brand.css", "").await.body.contains("#1d4e89"));
        site.say(&visitor, "propose").await; // for Wednesday, which is now closed
        assert!(
            lock(&site.ai.seen)
                .last()
                .unwrap()
                .contains("no visits on Wednesday")
        );
        let prompt = lock(&site.ai.seen)[0].clone();
        assert!(!prompt.contains("loan desk"));
        let prompt = lock(&site.ai.seen).last().unwrap().clone();
        assert!(prompt.contains("loan desk") && prompt.contains("Marathi"));

        // Alert contacts are private.
        assert!(!page.contains("Ravi") && !prompt.contains("Ravi"));
        assert!(!prompt.contains("00099"));
    }

    #[tokio::test]
    async fn wrong_settings_are_not_saved_and_the_form_keeps_what_was_typed() {
        let site = site().await;
        let cookie = site.log_in(PASSWORD).await.cookie();
        let csrf = site.csrf(&cookie).await;
        let before = site.store.settings().await;
        let changes = [
            ("buyer_questions", "What is your religion?"),
            ("main_colour", "#ffff00"),
            ("faq_answer", "</textarea><script>alert(1)</script>"),
        ];

        let form = settings_form(&csrf, &changes);
        let answer = site.submit("/dashboard/settings", &cookie, form).await;

        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(answer.body.contains("caste or religion"));
        assert!(answer.body.contains("must be darker"));
        assert!(answer.body.contains("What is your religion?"));
        assert!(!answer.body.contains("<script>"));
        assert_eq!(site.store.settings().await, before);

        for (path, csrf) in [("settings", "wrong"), ("properties", "")] {
            let path = format!("/dashboard/{path}");
            let answer = site.submit(&path, &cookie, settings_form(csrf, &[])).await;
            assert_eq!(answer.status, StatusCode::FORBIDDEN);
        }
        assert_eq!(site.store.settings().await, before);
    }

    #[tokio::test]
    async fn long_settings_in_hindi_are_accepted() {
        let site = site().await;
        let cookie = site.log_in(PASSWORD).await.cookie();
        let csrf = site.csrf(&cookie).await;
        let answer = "अ".repeat(600);
        let mut form = settings_form(&csrf, &[]);
        for _ in 0..39 {
            let faq = encode(&[("faq_question", "Question"), ("faq_answer", &answer)]);
            form = format!("{form}&{faq}");
        }

        let answer = site.submit("/dashboard/settings", &cookie, form).await;

        assert_eq!(answer.status, StatusCode::SEE_OTHER);
        assert_eq!(site.store.settings().await.unwrap().faqs.len(), 40);
    }

    #[tokio::test]
    async fn a_builder_can_add_a_feature_and_a_property_that_buyers_find() {
        let site = site().await;
        let visitor = site.new_visitor().await;
        let cookie = site.log_in(PASSWORD).await.cookie();
        let csrf = site.csrf(&cookie).await;
        let csrf = ("csrf", csrf.as_str());

        let form = encode(&[
            csrf,
            ("name", "Solar <b>panels</b>"),
            ("kind", "yes_no"),
            ("searchable", "yes"),
        ]);
        let answer = site
            .submit("/dashboard/properties/features", &cookie, form.clone())
            .await;
        assert_eq!(answer.status, StatusCode::SEE_OTHER);
        let again = site
            .submit("/dashboard/properties/features", &cookie, form)
            .await;
        assert!(again.body.contains("already used"));
        let field = site.store.custom_fields().await.unwrap().pop().unwrap();
        let field_input = format!("field_{}", field.id);

        let wrong = encode(&[
            csrf,
            ("name", "demo lake view"),
            ("status", "Available"),
            ("kind", "Plot"),
            ("area", "Baner"),
            ("price_lakh", "80"),
        ]);
        let answer = site.submit("/dashboard/properties", &cookie, wrong).await;
        assert!(answer.body.contains("already used"));
        let wrong = encode(&[csrf, ("name", "Demo X"), ("kind", "Plot"), ("bhk", "2")]);
        let answer = site.submit("/dashboard/properties", &cookie, wrong).await;
        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
        for part in [
            "Area is needed",
            "Price must be",
            "leave it empty",
            "Choose a status",
            "Demo X",
        ] {
            assert!(answer.body.contains(part), "{part} is missing");
        }

        let form = encode(&[
            csrf,
            ("name", "Demo Solar Flats"),
            ("status", "Available"),
            ("kind", "Flat"),
            ("area", "Baner"),
            ("bhk", "2"),
            ("price_lakh", "75"),
            ("size_sqft", "980"),
            ("possession_date", "2027-05-01"),
            (&field_input, "yes"),
        ]);
        let answer = site.submit("/dashboard/properties", &cookie, form).await;
        assert_eq!(answer.status, StatusCode::SEE_OTHER);

        // The buyer sees it at once, cheapest first, with the new feature.
        let answer = site.say(&visitor, "search").await.body;
        let answer: Value = serde_json::from_str(&answer).unwrap();
        let card = &answer["reply"]["cards"][0];
        assert_eq!(card["name"], "Demo Solar Flats");
        assert_eq!(card["size"], "980 sq ft");
        assert_eq!(card["possession"], "1 May 2027");
        assert_eq!(card["features"], json!(["Solar <b>panels</b>"]));

        for path in ["properties", "properties/11", "properties/features"] {
            let page = site.get(&format!("/dashboard/{path}"), &cookie).await;
            assert_eq!(page.status, StatusCode::OK);
            assert!(!page.body.contains("<b>panels"), "{path}");
        }
        let missing = site.get("/dashboard/properties/99", &cookie).await;
        assert_eq!(missing.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_sold_property_leaves_the_chat_and_warns_about_booked_visits() {
        let site = site().await;
        let booked = site.new_visitor().await;
        for text in ["contact", "propose", "book"] {
            site.say(&booked, text).await;
        }
        let pending = site.new_visitor().await;
        site.say(&pending, "contact").await;
        site.say(&pending, "propose").await;
        assert!(
            site.get("/messages", &pending)
                .await
                .body
                .contains("\"pending\":true")
        );
        let cookie = site.log_in(PASSWORD).await.cookie();
        let csrf = site.csrf(&cookie).await;
        let warning = "Please contact the buyer";
        let pages = ["", "/visits", "/leads/2"].map(|path| format!("/dashboard{path}"));
        for path in &pages {
            assert!(
                !site.get(path, &cookie).await.body.contains(warning),
                "{path}"
            );
        }

        for status in ["Sold", "Hidden"] {
            let form = encode(&[
                ("csrf", csrf.as_str()),
                ("name", "Demo Green Heights"),
                ("status", status),
                ("kind", "Flat"),
                ("area", "Baner"),
                ("bhk", "2"),
                ("price_lakh", "85"),
            ]);
            let answer = site.submit("/dashboard/properties/1", &cookie, form).await;
            assert_eq!(answer.status, StatusCode::SEE_OTHER);

            for path in &pages {
                assert!(
                    site.get(path, &cookie).await.body.contains(warning),
                    "{path}"
                );
            }
            let list = site.get("/dashboard/properties", &cookie).await.body;
            assert!(list.contains(&format!("<span class=\"badge\">{status}</span>")));
            // Nobody finds it any more, and Confirm is gone.
            let answer = site.say(&booked, "search").await.body;
            assert!(!answer.contains("Demo Green Heights"));
            let chat = site.get("/messages", &pending).await.body;
            assert!(chat.contains("\"pending\":false"));
        }
        site.say(&pending, "book").await;
        let visits = site.store.count("SELECT COUNT(*) FROM site_visits").await;
        assert_eq!(visits, 1);
    }

    #[tokio::test]
    async fn answers_are_on_the_lead_page_even_if_the_question_changes() {
        let site = site().await;
        let visitor = site.new_visitor().await;
        site.say(&visitor, "Hi").await;
        let answer = store::Answer {
            question: "Which floor?".to_string(),
            answer: "<b>Top</b>".to_string(),
        };
        site.store.save_answer(2, &answer).await.unwrap();
        let cookie = site.log_in(PASSWORD).await.cookie();
        let csrf = site.csrf(&cookie).await;
        let form = settings_form(&csrf, &[]); // has only another question
        site.submit("/dashboard/settings", &cookie, form).await;

        let page = site.get("/dashboard/leads/2", &cookie).await.body;

        for part in [
            "Which floor?",
            "Top",
            "When do you want to move in?",
            "Not answered yet",
        ] {
            assert!(page.contains(part), "{part} is missing");
        }
        assert!(!page.contains("<b>Top"));
        let other = site.get("/dashboard/leads/1", &cookie).await.body;
        assert!(!other.contains("Which floor?"));
    }

    #[tokio::test]
    async fn a_feature_can_be_switched_off_and_on_without_losing_values() {
        let site = site().await;
        let cookie = site.log_in(PASSWORD).await.cookie();
        let csrf = site.csrf(&cookie).await;
        let fields = site.store.custom_fields().await.unwrap();
        let garden = fields.iter().find(|f| f.name == "Garden").unwrap();
        let input = format!("field_{}", garden.id);
        let villa = "/dashboard/properties/7";
        let switch = async |on: bool| {
            let mut form = vec![("csrf", csrf.as_str()), ("name", "Garden")];
            form.extend(on.then_some(("active", "yes")));
            let path = format!("/dashboard/properties/features/{}", garden.id);
            let answer = site.submit(&path, &cookie, encode(&form)).await;
            assert_eq!(answer.status, StatusCode::SEE_OTHER);
        };
        let save_villa = async || {
            let form = encode(&[
                ("csrf", csrf.as_str()),
                ("name", "Demo Orchard Villa"),
                ("status", "Available"),
                ("kind", "Villa"),
                ("area", "Baner"),
                ("price_lakh", "275"),
            ]);
            let answer = site.submit(villa, &cookie, form).await;
            assert_eq!(answer.status, StatusCode::SEE_OTHER);
        };
        assert!(site.get(villa, &cookie).await.body.contains(&input));

        switch(false).await;
        assert!(!site.get(villa, &cookie).await.body.contains(&input));
        save_villa().await;
        switch(true).await;
        // This form was opened while the feature was off, so it doesn't have the input.
        save_villa().await;

        let project = site.store.find_project("Demo Orchard Villa").await;
        let features = project.unwrap().unwrap().features;
        assert!(features.iter().any(|f| f.field.id == garden.id));
    }

    // The connection to a CRM

    /// The Connection form, filled in for the fake CRM.
    async fn connection_form(site: &Site, csrf: &str, url: &str, action: &str) -> String {
        let fields = site.store.custom_fields().await.unwrap();
        let mapping = connection(url, &fields).mapping;
        let mut inputs = vec![
            ("csrf".to_string(), csrf.to_string()),
            ("mode".to_string(), "connected".to_string()),
            ("url".to_string(), url.to_string()),
            ("price_unit".to_string(), "rupees".to_string()),
            ("action".to_string(), action.to_string()),
        ];
        inputs.extend(mapping.names);
        let features = mapping.features.into_iter();
        inputs.extend(features.map(|(id, name)| (format!("feature_{id}"), name)));
        let inputs: Vec<_> = inputs
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        encode(&inputs)
    }

    #[tokio::test]
    async fn the_connection_page_tests_connects_and_makes_properties_read_only() {
        let site = site().await;
        let crm = Running::start(&site._dir, 0).await;
        let cookie = site.log_in(PASSWORD).await.cookie();
        let csrf = site.csrf(&cookie).await;
        let page = "/dashboard/connection";
        let own = site.store.all_projects().await.unwrap();

        let form = connection_form(&site, &csrf, &crm.url, "test").await;
        let answer = site.submit(page, &cookie, form).await;
        assert_eq!(answer.status, StatusCode::OK);
        assert!(
            answer
                .body
                .contains("The connection works. 6 properties read")
        );
        assert!(!site.store.connection().await.unwrap().connected);

        let form = connection_form(&site, &csrf, &crm.url, "save").await;
        let answer = site.submit(page, &cookie, form).await;
        assert_eq!(answer.status, StatusCode::SEE_OTHER);
        let shown = site.get(page, &cookie).await.body;
        assert!(
            shown.contains("Active now: Connected to your CRM") && shown.contains("Today, 14:30")
        );
        assert!(!shown.contains(KEY));

        let list = site.get("/dashboard/properties", &cookie).await.body;
        assert!(list.contains("Fake Lotus Heights") && list.contains("₹88.45 lakh"));
        assert!(!list.contains("Demo Green Heights") && !list.contains("Add property"));
        let id = site.store.all_projects().await.unwrap()[0].id;
        let path = format!("/dashboard/properties/{id}");
        let edit = site.get(&path, &cookie).await.body;
        assert!(edit.contains("<fieldset disabled>") && !edit.contains("Save property"));
        for path in [
            path.as_str(),
            "/dashboard/properties",
            "/dashboard/properties/1",
        ] {
            let form = encode(&[
                ("csrf", csrf.as_str()),
                ("name", "Changed"),
                ("status", "Available"),
                ("kind", "Plot"),
                ("area", "Baner"),
                ("price_lakh", "1"),
            ]);
            let answer = site.submit(path, &cookie, form).await;
            assert_eq!(answer.status, StatusCode::FORBIDDEN);
        }

        // Every page says which mode is on.
        for path in [
            "",
            "/leads",
            "/visits",
            "/alerts",
            "/properties",
            "/settings",
        ] {
            let shown = site.get(&format!("/dashboard{path}"), &cookie).await.body;
            assert!(shown.contains("Mode: </span>Connected</span>"), "{path}");
        }
        let shown = site.get(&format!("{page}?saved=true"), &cookie).await.body;
        assert!(shown.contains("Saved. Connected mode is now active"));

        // Back to Built-in: our own properties are as they were.
        let form = encode(&[
            ("csrf", csrf.as_str()),
            ("mode", "built-in"),
            ("url", &crm.url),
        ]);
        let answer = site.submit(page, &cookie, form).await;
        assert_eq!(answer.status, StatusCode::SEE_OTHER);
        assert_eq!(site.store.all_projects().await, Ok(own));
        let shown = site.get(&format!("{page}?saved=true"), &cookie).await.body;
        assert!(shown.contains("Saved. Built-in mode is now active"));
        assert!(shown.contains("Mode: </span>Built-in</span>"));
    }

    #[tokio::test]
    async fn the_connection_page_shows_mistakes_and_what_waits() {
        let site = site().await;
        let crm = Running::start(&site._dir, 0).await;
        let cookie = site.log_in(PASSWORD).await.cookie();
        let csrf = site.csrf(&cookie).await;
        let page = "/dashboard/connection";

        let form = connection_form(&site, &csrf, "http://crm.example.com", "test").await;
        let form = form.replace("title", "");
        let answer = site.submit(page, &cookie, form).await;
        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(answer.body.contains("must start with https://"));
        assert!(answer.body.contains("Properties: Name is needed"));
        assert!(!site.store.connection().await.unwrap().connected);

        let form = connection_form(&site, &csrf, &crm.url, "save").await;
        site.submit(page, &cookie, form).await;
        crm.set(crate::fake_crm::testing::DOWN);
        let visitor = site.new_visitor().await;
        site.say(&visitor, "contact").await;
        let answer = site
            .submit(&format!("{page}/sync"), &cookie, encode(&[("csrf", &csrf)]))
            .await;
        assert_eq!(answer.status, StatusCode::SEE_OTHER);

        let shown = site.get(page, &cookie).await.body;
        for part in [
            "The last sync did not work",
            "Lead details",
            "Waiting",
            "Today, 14:30",
        ] {
            assert!(shown.contains(part), "{part} is missing");
        }
        assert!(!shown.contains("Asha") && !shown.contains("98000"));
        let overview = site.get("/dashboard", &cookie).await.body;
        assert!(overview.contains("1 waiting, 0 failed"));

        for path in ["", "/sync", "/retry"] {
            let form = encode(&[("csrf", "wrong"), ("mode", "built-in")]);
            let answer = site.submit(&format!("{page}{path}"), &cookie, form).await;
            assert_eq!(answer.status, StatusCode::FORBIDDEN);
        }
        assert!(site.store.connection().await.unwrap().connected);
    }
}
