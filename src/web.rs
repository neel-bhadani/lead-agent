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
use crate::brand::{self, BUILDER_NAME};
use crate::chat::{ChatError, ChatService, RecentTimes, lock};
use crate::dashboard::{self, Dashboard};
use crate::llm::ChatModel;
use crate::store::{LeadStore, Sender, SessionStore, StoreError};
use crate::token;

/// The `__Host-` start makes browsers insist on HTTPS and this exact website.
const CHAT_COOKIE: &str = "__Host-chat";
/// For all visitors together. Without it, a script could skip the message limit
/// by asking for a new cookie each time.
const MAX_NEW_VISITORS_PER_MINUTE: usize = 30;
/// Far more than the longest allowed message needs.
const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// Only our own files may run or load. Even if some unsafe text got into a page,
/// the browser would refuse to run it as a script.
const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'self'; \
style-src 'self'; connect-src 'self'; form-action 'self'; base-uri 'none'; \
frame-ancestors 'none'";

/// Short names for what every page function below needs.
pub trait WebModel: ChatModel + Clone + 'static {}
impl<T: ChatModel + Clone + 'static> WebModel for T {}
pub trait WebStore: LeadStore + SessionStore + Clone + 'static {}
impl<T: LeadStore + SessionStore + Clone + 'static> WebStore for T {}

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
        .route("/", get(chat_page))
        .route("/brand.css", get(|| async { file(CSS, brand::css()) }))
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
    brand: &'static str,
}

async fn chat_page() -> Response {
    dashboard::page(
        StatusCode::OK,
        ChatPage {
            brand: BUILDER_NAME,
        },
    )
}

/// CSRF protection for every form and button. Browsers say in this header where a
/// request came from, and a page can't fake it. Dashboard forms also have a token.
async fn refuse_other_websites(request: Request, next: Next) -> Response {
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
async fn add_security_headers(request: Request, next: Next) -> Response {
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
    use crate::sqlite::SqliteStore;
    use crate::sqlite::testing::{open_in, temp_dir};
    use crate::store::{Contact, Requirements};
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
        let chat = ChatService::new(ai.clone(), store.clone(), fixed_time);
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
            area: Some(bad.to_string()),
            bhk: Some(2),
            max_price_lakh: Some(90),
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
        assert!(page.contains("₹90 lakh"));
        assert!(page.contains("+919800000000"));
        assert!(page.contains("Demo Green Heights"));
    }

    #[tokio::test]
    async fn every_dashboard_page_needs_a_login() {
        let site = site().await;
        for path in ["", "/leads", "/leads/1", "/visits", "/alerts"] {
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
            "price": "₹85 lakh"
        }]);
        assert_eq!(answer["reply"]["cards"], cards);
        let history = site.get("/messages", &cookie).await.body;
        let history: Value = serde_json::from_str(&history).unwrap();
        assert_eq!(history["messages"][1]["cards"], cards);
    }

    #[tokio::test]
    async fn a_visit_is_booked_only_after_a_yes_and_a_contact() {
        let site = site().await;
        let cookie = site.new_visitor().await;
        let visits = async || site.store.count("SELECT COUNT(*) FROM site_visits").await;

        let answer = site.say(&cookie, "propose and book").await.body;
        assert!(answer.contains("pending_visit") && answer.contains("\"pending\":true"));
        assert_eq!(visits().await, 0); // same message

        site.say(&cookie, "book").await;
        assert_eq!(visits().await, 0); // no phone

        site.say(&cookie, "contact").await;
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
}
