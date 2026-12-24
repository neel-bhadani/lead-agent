//! The website: turns HTTP requests into calls to `ChatService` and back.
//! Like routes/web.php and a controller in Laravel.
//!
//! Which builder a request belongs to is decided in only two places: `open_chat` reads
//! it from the chat link, and `login` in dashboard.rs from the logged-in user.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use askama::Template;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Form, Path, Query, State};
use axum::http::{HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router, extract::Request};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use chrono::{NaiveDate, NaiveDateTime};
use serde::Deserialize;
use serde_json::json;

use crate::agent::AgentReply;
use crate::campaigns::Campaign;
use crate::cards::Card;
use crate::chat::{ChatError, ChatService, MAX_MESSAGE_CHARS, RecentTimes, lock};
use crate::connector::{Connector, CrmAccess};
use crate::dashboard;
use crate::form::FormData;
use crate::frontend::{self, Frontend};
use crate::llm::{AiStatus, ChatModel};
use crate::online::Proxy;
use crate::projects::for_buyers;
use crate::settings::Settings;
use crate::sqlite::{Builder, Database};
use crate::store::{Contact, LeadStore, NewAlert, Sender, SessionStore, SettingsStore, StoreError};
use crate::tools::{one_line, parse_phone};
use crate::usage::Counted;
use crate::users::LoginLimits;
use crate::users_page;
use crate::{
    admin_page, api, campaigns_page, connection_page, dashboard_api, features_page, import_page,
    login_page, projects_page, sales_page, settings_page, token, units_page,
};

/// The `__Host-` start makes browsers insist on HTTPS and this exact website. The
/// builder's id follows, so each builder's chat has its own cookie.
const CHAT_COOKIE: &str = "__Host-chat-";
/// For all visitors of one builder together. Without it, a script could skip the
/// message limit by asking for a new cookie each time.
const MAX_NEW_VISITORS_PER_MINUTE: usize = 30;
/// Far more than the longest allowed message needs.
const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// Many long FAQs in Hindi need much more, because of how forms are sent.
const MAX_SETTINGS_BYTES: usize = 512 * 1024;
/// For a CSV file with 500 lines. In a form, letters such as Hindi ones need 9 bytes.
const MAX_IMPORT_BYTES: usize = 2 * 1024 * 1024;
/// How often we look if there is a new builder that needs a worker.
const LOOK_FOR_BUILDERS_EVERY: Duration = Duration::from_secs(5);
/// The host waits only a short time for an answer about our health.
const TIME_FOR_HEALTH: Duration = Duration::from_secs(3);
/// The alert for somebody who left their details while the AI chat was closed.
pub const CONTACT_FORM: &str = "contact_form";

/// Only our own files may run or load. Even if some unsafe text got into a page,
/// the browser would refuse to run it as a script.
const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'self'; \
style-src 'self'; img-src 'self'; font-src 'self'; connect-src 'self'; form-action 'self'; base-uri 'none'; \
frame-ancestors 'none'";

/// The look of the pages made here. React uses the same files, so there is only one copy.
const STYLE: &str = concat!(
    include_str!("../frontend/src/theme/tokens.css"),
    include_str!("../frontend/src/theme/base.css"),
    include_str!("../frontend/src/ui/ui.css"),
    include_str!("../static/style.css"),
);
const DASHBOARD_STYLE: &str = concat!(
    include_str!("../frontend/src/dashboard/dashboard.css"),
    include_str!("../static/dashboard.css"),
);

/// A short name for what every page function below needs.
pub trait WebModel: ChatModel + Clone + 'static {}
impl<T: ChatModel + Clone + 'static> WebModel for T {}

/// One builder's own part of the app: store, chats and limits. Nothing in here is
/// shared with another builder except the database file and the AI service.
pub struct BuilderSite<M> {
    pub chat: ChatService<Counted<M>, Connector>,
    new_visitors: Mutex<RecentTimes>,
}

/// Everything the pages need. Shared by all requests, unlike in PHP.
pub struct App<M> {
    pub database: Database,
    pub clock: fn() -> NaiveDateTime,
    pub logins: LoginLimits,
    /// The address that buyers use, such as https://example.com, for campaign links.
    pub public_url: String,
    /// Who is believed about a visitor's address.
    pub proxy: Proxy,
    /// The built React pages.
    pub frontend: Frontend,
    model: M,
    access: CrmAccess,
    sites: Mutex<HashMap<u32, Arc<BuilderSite<M>>>>,
}

impl<M: WebModel> App<M> {
    pub fn new(
        database: Database,
        model: M,
        access: CrmAccess,
        clock: fn() -> NaiveDateTime,
        public_url: String,
        proxy: Proxy,
        frontend: Frontend,
    ) -> Arc<Self> {
        Arc::new(Self {
            database,
            clock,
            logins: LoginLimits::default(),
            public_url,
            proxy,
            frontend,
            model,
            access,
            sites: Mutex::default(),
        })
    }

    /// Which AI is used, and if it has a problem. For the platform admin.
    pub fn ai_status(&self) -> AiStatus {
        self.model.status()
    }

    /// The part of one builder, made the first time it is needed.
    pub fn site(&self, builder_id: u32) -> Arc<BuilderSite<M>> {
        let mut sites = lock(&self.sites);
        let site = sites.entry(builder_id).or_insert_with(|| {
            let store = self.database.builder(builder_id);
            let model = Counted::new(self.model.clone(), store.clone(), self.clock);
            let store = Connector::new(store, self.access.clone(), self.clock);
            Arc::new(BuilderSite {
                chat: ChatService::new(model, store, self.clock),
                new_visitors: Mutex::default(),
            })
        });
        site.clone()
    }

    /// Runs next to the web server. Every builder gets their own worker, so a slow or
    /// broken CRM only holds up its own builder. A switched-off builder keeps theirs,
    /// because visits that were booked before still have to reach the CRM.
    pub async fn work(self: Arc<Self>) {
        let mut working = std::collections::HashSet::new();
        loop {
            match self.database.builders().await {
                Ok(builders) => {
                    for builder in builders {
                        if working.insert(builder.id) {
                            tokio::spawn(self.site(builder.id).chat.store.clone().work());
                        }
                    }
                }
                Err(error) => eprintln!("Could not read the builders. {error}"),
            }
            tokio::time::sleep(LOOK_FOR_BUILDERS_EVERY).await;
        }
    }
}

pub fn router<M: WebModel>(app: Arc<App<M>>) -> Router {
    Router::new()
        .route("/", get(home::<M>))
        .route("/health", get(health::<M>))
        // The React pages
        .route("/assets/{name}", get(frontend::asset::<M>))
        .route("/api/session", get(api::session::<M>))
        .route("/api/login", post(api::log_in::<M>))
        .route("/api/logout", post(api::log_out::<M>))
        .route("/api/password", post(api::change_password::<M>))
        .route("/api/dashboard/overview", get(dashboard_api::overview::<M>))
        .route("/api/dashboard/leads", get(dashboard_api::leads::<M>))
        .route("/api/dashboard/leads/{id}", get(dashboard_api::lead::<M>))
        .route(
            "/api/dashboard/leads/{id}/sale",
            post(dashboard_api::mark_sold::<M>),
        )
        .route(
            "/api/dashboard/leads/{id}/sale/undo",
            post(dashboard_api::undo_sale::<M>),
        )
        .route("/api/dashboard/visits", get(dashboard_api::visits::<M>))
        .route("/api/dashboard/alerts", get(dashboard_api::alerts::<M>))
        .route(
            "/api/dashboard/alerts/{id}/done",
            post(dashboard_api::alert_done::<M>),
        )
        // The old pages
        .route(
            "/brand.css",
            get(|| async { file(CSS, Settings::default().css()) }),
        )
        .route("/style.css", get(|| async { file(CSS, STYLE) }))
        .route(
            "/chat.css",
            get(|| async { file(CSS, include_str!("../static/chat.css")) }),
        )
        .route(
            "/chat.js",
            get(|| async { file(JS, include_str!("../static/chat.js")) }),
        )
        .route(
            "/dashboard.css",
            get(|| async { file(CSS, DASHBOARD_STYLE) }),
        )
        .route(
            "/dashboard.js",
            get(|| async { file(JS, include_str!("../static/dashboard.js")) }),
        )
        // For buyers
        .route("/c/{slug}", get(chat_page::<M>))
        .route("/c/{slug}/brand.css", get(brand_css::<M>))
        .route("/c/{slug}/session", post(start_session::<M>))
        .route(
            "/c/{slug}/messages",
            get(show_messages::<M>).post(send_message::<M>),
        )
        .route("/c/{slug}/contact", post(leave_contact::<M>))
        // For everybody with an account
        .route(
            "/login",
            get(login_page::show::<M>).post(login_page::log_in::<M>),
        )
        .route("/logout", post(login_page::log_out::<M>))
        .route(
            "/password",
            get(login_page::password::<M>).post(login_page::change_password::<M>),
        )
        // For staff and owners
        .route("/dashboard", get(dashboard::overview::<M>))
        .route("/dashboard/brand.css", get(dashboard::brand_css::<M>))
        .route("/dashboard/leads", get(dashboard::leads::<M>))
        .route("/dashboard/leads/{id}", get(dashboard::lead::<M>))
        .route("/dashboard/visits", get(dashboard::visits::<M>))
        .route("/dashboard/alerts", get(dashboard::alerts::<M>))
        .route(
            "/dashboard/alerts/{id}/done",
            post(dashboard::alert_done::<M>),
        )
        .route("/dashboard/leads/{id}/sale", post(sales_page::mark::<M>))
        .route(
            "/dashboard/leads/{id}/sale/undo",
            post(sales_page::undo::<M>),
        )
        // Staff can look at these, and only owners can change them
        .route(
            "/dashboard/campaigns",
            get(campaigns_page::list::<M>).post(campaigns_page::create::<M>),
        )
        .route("/dashboard/campaigns/new", get(campaigns_page::new::<M>))
        .route(
            "/dashboard/campaigns/export.csv",
            get(campaigns_page::csv::<M>),
        )
        .route(
            "/dashboard/campaigns/{id}",
            get(campaigns_page::show::<M>).post(campaigns_page::update::<M>),
        )
        .route(
            "/dashboard/campaigns/{id}/qr.svg",
            get(campaigns_page::qr::<M>),
        )
        .route(
            "/dashboard/projects",
            get(projects_page::list::<M>).post(projects_page::create::<M>),
        )
        .route("/dashboard/projects/new", get(projects_page::new::<M>))
        .route(
            "/dashboard/projects/import",
            get(import_page::show::<M>)
                .post(import_page::preview::<M>)
                .layer(DefaultBodyLimit::max(MAX_IMPORT_BYTES)),
        )
        .route(
            "/dashboard/projects/import/save",
            post(import_page::save::<M>).layer(DefaultBodyLimit::max(MAX_IMPORT_BYTES)),
        )
        .route(
            "/dashboard/projects/import/sample.csv",
            get(import_page::sample::<M>),
        )
        .route(
            "/dashboard/projects/{id}",
            get(projects_page::show::<M>).post(projects_page::update::<M>),
        )
        .route(
            "/dashboard/projects/{id}/edit",
            get(projects_page::edit::<M>),
        )
        .route(
            "/dashboard/projects/{id}/units",
            post(units_page::create::<M>),
        )
        .route(
            "/dashboard/projects/{id}/units/new",
            get(units_page::new::<M>),
        )
        .route(
            "/dashboard/projects/{id}/units/{unit}",
            get(units_page::edit::<M>).post(units_page::update::<M>),
        )
        .route(
            "/dashboard/projects/features",
            get(features_page::show::<M>).post(features_page::add::<M>),
        )
        .route(
            "/dashboard/projects/features/{id}",
            post(features_page::update::<M>),
        )
        .route(
            "/dashboard/connection",
            get(connection_page::show::<M>).post(connection_page::save::<M>),
        )
        .route(
            "/dashboard/connection/sync",
            post(connection_page::sync_now::<M>),
        )
        .route(
            "/dashboard/connection/retry",
            post(connection_page::try_again::<M>),
        )
        .route(
            "/dashboard/connection/key/remove",
            post(connection_page::remove_key::<M>),
        )
        .route(
            "/dashboard/settings",
            get(settings_page::show::<M>)
                .post(settings_page::save::<M>)
                .layer(DefaultBodyLimit::max(MAX_SETTINGS_BYTES)),
        )
        .route(
            "/dashboard/users",
            get(users_page::show::<M>).post(users_page::add::<M>),
        )
        .route(
            "/dashboard/users/{id}/switch",
            post(users_page::switch::<M>),
        )
        .route(
            "/dashboard/users/{id}/projects",
            get(users_page::access::<M>).post(users_page::save_access::<M>),
        )
        .route(
            "/dashboard/users/{id}/password",
            post(users_page::new_password::<M>),
        )
        // Only for the platform admin
        .route(
            "/admin",
            get(admin_page::list::<M>).post(admin_page::add::<M>),
        )
        .route("/admin/builders/{id}", get(admin_page::builder::<M>))
        .route("/admin/builders/{id}/switch", post(admin_page::switch::<M>))
        .route(
            "/admin/builders/{id}/limits",
            post(admin_page::save_limits::<M>),
        )
        .route(
            "/admin/builders/{id}/owners",
            post(admin_page::add_owner::<M>),
        )
        .route(
            "/admin/builders/{id}/owners/{user}/password",
            post(admin_page::new_password::<M>),
        )
        .fallback(no_such_page)
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
        .layer(middleware::from_fn(refuse_other_websites))
        .layer(middleware::from_fn(add_security_headers))
        .with_state(app)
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

/// The builder's main colour as a stylesheet.
pub fn colour_file(settings: &Settings) -> Response {
    file(CSS, settings.css()).into_response()
}

/// For the host, which asks if the app still works. It says nothing about the reason.
async fn health<M: WebModel>(State(app): State<Arc<App<M>>>) -> Response {
    let read = tokio::time::timeout(TIME_FOR_HEALTH, app.database.can_be_read()).await;
    let problem = match read {
        Ok(Ok(())) => return "ok".into_response(),
        Ok(Err(error)) => error.to_string(),
        Err(_) => "It took too long.".to_string(),
    };
    eprintln!("The database can't be read. {problem}");
    (StatusCode::SERVICE_UNAVAILABLE, "not working").into_response()
}

/// For an address that this app doesn't have.
#[derive(Template)]
#[template(path = "no_page.html")]
struct NoPage;

/// The same answer for everybody, so it says nothing about builders or leads.
async fn no_such_page(uri: Uri) -> Response {
    if uri.path().starts_with("/api/") {
        return api::error(StatusCode::NOT_FOUND, "This address does not exist.");
    }
    dashboard::page(StatusCode::NOT_FOUND, NoPage)
}

/// A page with only a title and a text.
#[derive(Template)]
#[template(path = "note.html")]
struct NotePage {
    /// The address of the stylesheet with the colour.
    colour: String,
    brand: String,
    initial: char,
    text: String,
    login: bool,
}

/// It doesn't list the builders: who they are is nobody else's business.
async fn home<M: WebModel>(State(app): State<Arc<App<M>>>) -> Response {
    if let Some(page) = app.frontend.landing() {
        return page;
    }
    let template = NotePage {
        colour: "/brand.css".to_string(),
        brand: "Property assistant".to_string(),
        initial: 'P',
        text: "To chat, please open the link that you got from your builder.".to_string(),
        login: true,
    };
    dashboard::page(StatusCode::OK, template)
}

fn no_such_chat() -> Response {
    let template = NotePage {
        colour: "/brand.css".to_string(),
        brand: "Chat not found".to_string(),
        initial: '?',
        text: "This chat link doesn't exist. Please check it, or ask your builder for the link."
            .to_string(),
        login: false,
    };
    dashboard::page(StatusCode::NOT_FOUND, template)
}

fn switched_off(slug: &str, settings: Settings) -> Response {
    let template = NotePage {
        colour: format!("/c/{slug}/brand.css"),
        initial: settings.initial(),
        text: format!(
            "Our chat is closed at the moment. Please contact {} directly. Thank you for \
             your understanding.",
            settings.builder_name
        ),
        brand: settings.builder_name,
        login: false,
    };
    dashboard::page(StatusCode::OK, template)
}

/// The builder of a chat link. This is the only place that decides it for buyers.
async fn find_builder<M: WebModel>(
    app: &App<M>,
    slug: &str,
) -> Result<Option<(Builder, Arc<BuilderSite<M>>)>, StoreError> {
    let builder = app.database.builder_by_slug(slug).await?;
    Ok(builder.map(|builder| {
        let site = app.site(builder.id);
        (builder, site)
    }))
}

/// The builder of a chat link, if they are switched on.
async fn open_chat<M: WebModel>(
    app: &App<M>,
    slug: &str,
) -> Result<(Builder, Arc<BuilderSite<M>>), WebError> {
    match find_builder(app, slug).await? {
        None => Err(WebError::NoBuilder),
        Some((builder, _)) if !builder.active => Err(WebError::SwitchedOff),
        Some(found) => Ok(found),
    }
}

#[derive(Template)]
#[template(path = "chat.html")]
struct ChatPage {
    slug: String,
    brand: String,
    initial: char,
    agent_name: String,
    welcome: String,
    /// The code of a running campaign, or "". A wrong code looks the same as none.
    ad: String,
    /// The card of the campaign's project as JSON, or "".
    ad_card: String,
    /// The buyer has an older chat and comes from a new ad, so the card goes below it.
    ad_is_new: bool,
}

/// Instead of the chat when the builder's monthly limit is reached.
#[derive(Template)]
#[template(path = "contact.html")]
struct ContactPage {
    slug: String,
    /// The code of a running campaign, or "".
    ad: String,
    brand: String,
    initial: char,
    sent: bool,
    error: String,
    name: String,
    phone: String,
    message: String,
}

impl ContactPage {
    fn new(slug: String, ad: String, settings: Settings) -> Self {
        Self {
            slug,
            ad,
            initial: settings.initial(),
            brand: settings.builder_name,
            sent: false,
            error: String::new(),
            name: String::new(),
            phone: String::new(),
            message: String::new(),
        }
    }
}

/// The campaign of a link like /c/demo-homes?ad=code. For a wrong, stopped or other
/// builder's code this is None, so nothing tells the buyer about it.
async fn campaign_of(
    store: &Connector,
    code: &str,
    now: NaiveDateTime,
) -> Result<Option<Campaign>, StoreError> {
    store.local().running_campaign(code, now.date()).await
}

/// The card of the campaign's project, if something in it is available in the list of
/// today's mode.
async fn ad_card(store: &Connector, campaign: &Campaign) -> Result<Option<Card>, StoreError> {
    let Some(id) = campaign.project_id else {
        return Ok(None);
    };
    let settings = store.settings().await?;
    let projects = for_buyers(store.all_projects().await?, settings.show_units_left);
    let project = projects.iter().find(|project| project.id == id);
    let project = project.and_then(|project| project.only_available());
    Ok(project.map(|project| Card::project(&project, &[])))
}

/// Saves which ad the buyer came from. It is only called when they send something, so
/// link previews and bots that just open the page count for nothing. A problem here never
/// stops the chat.
async fn remember_ad(store: &Connector, lead_id: u32, code: &str, now: NaiveDateTime) {
    let saved = async {
        if let Some(campaign) = campaign_of(store, code, now).await? {
            store.local().came_from(lead_id, campaign.id, now).await?;
        }
        Ok::<_, StoreError>(())
    };
    if let Err(error) = saved.await {
        eprintln!("Lead {lead_id}: the campaign was not saved. {error}");
    }
}

async fn chat_page<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    Path(slug): Path<String>,
    cookies: CookieJar,
    // Facebook and others add their own values to a link, so nothing here can be wrong.
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let query = FormData(query);
    let sent = query.get("sent") == "true";
    let made = async {
        let Some((builder, site)) = find_builder(&app, &slug).await? else {
            return Ok(no_such_chat());
        };
        let store = &site.chat.store;
        let settings = store.settings().await?;
        if !builder.active {
            return Ok(switched_off(&builder.slug, settings));
        }
        let now = (app.clock)();
        let campaign = campaign_of(store, &query.get("ad"), now).await?;
        let ad = campaign
            .as_ref()
            .map(|c| c.code.clone())
            .unwrap_or_default();
        let lead_id = current_lead(store, builder.id, &cookies).await?;
        let open = match lead_id {
            Some(lead_id) => store.may_chat(lead_id, now, false).await?,
            None => store.local().usage(now).await?.has_room(),
        };
        if sent || !open {
            let template = ContactPage {
                sent,
                ..ContactPage::new(builder.slug, ad, settings)
            };
            return Ok(dashboard::page(StatusCode::OK, template));
        }
        let card = match &campaign {
            Some(campaign) => ad_card(store, campaign).await?,
            None => None,
        };
        let latest = match lead_id {
            Some(lead_id) => store.local().latest_campaign(lead_id).await?,
            None => None,
        };
        let template = ChatPage {
            ad_card: card
                .and_then(|card| serde_json::to_string(&card).ok())
                .unwrap_or_default(),
            ad_is_new: campaign.is_some_and(|c| Some(c.id) != latest),
            ad,
            slug: builder.slug,
            initial: settings.initial(),
            brand: settings.builder_name,
            agent_name: settings.agent_name,
            welcome: settings.welcome_message,
        };
        Ok::<_, StoreError>(dashboard::page(StatusCode::OK, template))
    };
    made.await
        .unwrap_or_else(|error| dashboard::problem(&error))
}

/// The builder's main colour. Also for a switched-off builder, whose page has it too.
async fn brand_css<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    Path(slug): Path<String>,
) -> Response {
    let site = match find_builder(&app, &slug).await {
        Ok(Some((_, site))) => site,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return dashboard::problem(&error),
    };
    match site.chat.store.settings().await {
        Ok(settings) => colour_file(&settings),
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
    ] {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    // Chats and leads are private, so browsers must not keep copies. Only the built
    // React files say something else.
    response
        .headers_mut()
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    response
}

/// A cookie that scripts can't read and that goes away when the browser closes.
pub fn session_cookie(name: String, token: String) -> Cookie<'static> {
    Cookie::build((name, token))
        .path("/")
        .http_only(true)
        .secure(true)
        .same_site(SameSite::Lax)
        .build()
}

/// The only place that decides which lead a browser is. It uses nothing but the
/// secret cookie, so a visitor can't ask for another lead. `store` only finds leads of
/// its own builder, whatever cookie is sent.
async fn current_lead(
    store: &impl SessionStore,
    builder_id: u32,
    cookies: &CookieJar,
) -> Result<Option<u32>, StoreError> {
    match cookies.get(&format!("{CHAT_COOKIE}{builder_id}")) {
        Some(cookie) => store.lead_for_session(&token::hash(cookie.value())).await,
        None => Ok(None),
    }
}

/// Creates a lead for a new browser. Returns the lead's id and its cookie.
async fn new_lead<M: WebModel>(
    app: &App<M>,
    builder: &Builder,
    site: &BuilderSite<M>,
    chat: bool,
) -> Result<(u32, Cookie<'static>), WebError> {
    if !lock(&site.new_visitors).allow(MAX_NEW_VISITORS_PER_MINUTE, Instant::now()) {
        eprintln!("Builder {}: too many new visitors this minute.", builder.id);
        return Err(ChatError::Unavailable.into());
    }
    let token = token::new_token();
    let store = &site.chat.store;
    let lead_id = store
        .start_session(&token::hash(&token), (app.clock)(), chat)
        .await?
        .ok_or(WebError::LimitReached)?;
    let name = format!("{CHAT_COOKIE}{}", builder.id);
    Ok((lead_id, session_cookie(name, token)))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SessionStart {
    ad: String,
}

/// Called by the page just before a message is sent. A new browser gets a new
/// lead and a cookie; a known browser keeps its own.
async fn start_session<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    Path(slug): Path<String>,
    cookies: CookieJar,
    body: Bytes,
) -> Result<Response, WebError> {
    // Unreadable means the same as no campaign.
    let start: SessionStart = serde_json::from_slice(&body).unwrap_or_default();
    let now = (app.clock)();
    let (builder, site) = open_chat(&app, &slug).await?;
    let store = &site.chat.store;
    if let Some(lead_id) = current_lead(store, builder.id, &cookies).await? {
        if !store.may_chat(lead_id, now, true).await? {
            return Err(WebError::LimitReached);
        }
        remember_ad(store, lead_id, &start.ad, now).await;
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let (lead_id, cookie) = new_lead(&app, &builder, &site, true).await?;
    remember_ad(store, lead_id, &start.ad, now).await;
    Ok((StatusCode::NO_CONTENT, cookies.add(cookie)).into_response())
}

async fn show_messages<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    Path(slug): Path<String>,
    cookies: CookieJar,
) -> Result<Response, WebError> {
    let (builder, site) = open_chat(&app, &slug).await?;
    let Some(lead_id) = current_lead(&site.chat.store, builder.id, &cookies).await? else {
        return Ok(Json(json!({ "messages": [], "pending": false })).into_response());
    };
    let messages = site.chat.history(lead_id).await?;
    let today = (app.clock)().date();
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
    let pending = site.chat.has_pending_visit(lead_id).await?;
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

async fn send_message<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    Path(slug): Path<String>,
    cookies: CookieJar,
    Json(message): Json<NewMessage>,
) -> Result<Response, WebError> {
    let (builder, site) = open_chat(&app, &slug).await?;
    let store = &site.chat.store;
    let lead_id = current_lead(store, builder.id, &cookies)
        .await?
        .ok_or(WebError::NoSession)?;
    if !store.may_chat(lead_id, (app.clock)(), true).await? {
        return Err(WebError::LimitReached);
    }
    let reply = site.chat.send(lead_id, &message.text, &message.id).await?;
    let pending = site.chat.has_pending_visit(lead_id).await?;
    Ok(Json(json!({ "reply": reply_json(&reply), "pending": pending })).into_response())
}

#[derive(Deserialize)]
struct ContactForm {
    name: String,
    phone: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    ad: String,
}

/// The form that new buyers see at the monthly limit. No AI is used here.
async fn leave_contact<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    Path(slug): Path<String>,
    cookies: CookieJar,
    Form(form): Form<ContactForm>,
) -> Response {
    match save_contact(&app, &slug, cookies, form).await {
        Ok(response) => response,
        Err(WebError::NoBuilder) => no_such_chat(),
        // The page itself says that the chat is closed.
        Err(WebError::SwitchedOff) => Redirect::to(&format!("/c/{slug}")).into_response(),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Sorry, your details could not be saved. Please go back and try again in a few \
             minutes.",
        )
            .into_response(),
    }
}

async fn save_contact<M: WebModel>(
    app: &App<M>,
    slug: &str,
    cookies: CookieJar,
    form: ContactForm,
) -> Result<Response, WebError> {
    let (builder, site) = open_chat(app, slug).await?;
    let store = &site.chat.store;
    let name = one_line(&form.name);
    let message = one_line(&form.message);
    let error = if name.is_empty() || name.chars().count() > 80 {
        "Please type your name, with at most 80 characters.".to_string()
    } else if message.chars().count() > MAX_MESSAGE_CHARS {
        format!("Please keep your message under {MAX_MESSAGE_CHARS} characters.")
    } else {
        String::new()
    };
    let phone = parse_phone(&json!(form.phone.trim()));
    let (Ok(phone), true) = (phone, error.is_empty()) else {
        let error = match error.is_empty() {
            true => "Please type a 10-digit mobile number, or start with + and a country code."
                .to_string(),
            false => error,
        };
        let campaign = campaign_of(store, &form.ad, (app.clock)()).await?;
        let ad = campaign.map(|c| c.code).unwrap_or_default();
        let template = ContactPage {
            error,
            name: form.name,
            phone: form.phone,
            message: form.message,
            ..ContactPage::new(builder.slug, ad, store.settings().await?)
        };
        return Ok(dashboard::page(StatusCode::UNPROCESSABLE_ENTITY, template));
    };

    let (lead_id, cookies) = match current_lead(store, builder.id, &cookies).await? {
        Some(lead_id) => (lead_id, cookies),
        None => {
            let (lead_id, cookie) = new_lead(app, &builder, &site, false).await?;
            (lead_id, cookies.add(cookie))
        }
    };
    let contact = Contact {
        name: Some(name),
        phone: Some(phone),
    };
    remember_ad(store, lead_id, &form.ad, (app.clock)()).await;
    store.save_contact(lead_id, &contact).await?;
    // Sending the form twice is not another job for the team.
    let summary = match message.is_empty() {
        true => "Please call the buyer.".to_string(),
        false => format!("Please call the buyer. They wrote: {message}"),
    };
    let lead = store.lead(lead_id).await?;
    let known = lead.is_some_and(|lead| {
        let mut alerts = lead.alerts.iter().filter(|alert| alert.done_at.is_none());
        alerts.any(|alert| alert.reason == CONTACT_FORM && alert.summary == summary)
    });
    if !known {
        let alert = NewAlert {
            reason: CONTACT_FORM.to_string(),
            summary,
            created_at: (app.clock)(),
        };
        store.add_alert(lead_id, &alert).await?;
    }
    let done = Redirect::to(&format!("/c/{}?sent=true", builder.slug));
    Ok((cookies, done).into_response())
}

/// A problem, turned into a status code and a friendly message for the page.
pub enum WebError {
    Chat(ChatError),
    NoSession,
    NoBuilder,
    SwitchedOff,
    /// The page then loads again and shows the contact form.
    LimitReached,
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
        let reload = matches!(self, Self::LimitReached | Self::SwitchedOff);
        let (status, message) = match self {
            Self::NoSession => (
                StatusCode::UNAUTHORIZED,
                "Your browser didn't keep our cookie. Please allow cookies and try again."
                    .to_string(),
            ),
            Self::NoBuilder => (
                StatusCode::NOT_FOUND,
                "This chat link doesn't exist.".to_string(),
            ),
            Self::SwitchedOff => (
                StatusCode::FORBIDDEN,
                "Our chat is closed at the moment.".to_string(),
            ),
            Self::LimitReached => (
                StatusCode::FORBIDDEN,
                "Please leave your details, and our team will contact you.".to_string(),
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
        (status, Json(json!({ "error": message, "reload": reload }))).into_response()
    }
}

/// Helpers for tests in any file.
#[cfg(test)]
pub mod testing {
    use super::*;
    use crate::chat::testing::{FakeAi, fixed_time};
    use crate::connector::testing::access;
    use crate::fake_crm::testing::{KEY, connection};
    use crate::sqlite::testing::{open_in, temp_dir};
    use crate::sqlite::{NewUser, SqliteStore};
    use crate::users::{Role, hash_password};
    use axum::body::{Body, to_bytes};
    use tempfile::TempDir;
    use tower::ServiceExt;

    pub const PASSWORD: &str = "fake-test-password";

    /// The website with a fake AI and its own temporary database.
    pub struct Site {
        pub router: Router,
        pub store: SqliteStore,
        pub ai: FakeAi,
        pub _dir: TempDir,
    }

    pub struct Answer {
        pub status: StatusCode,
        /// The Set-Cookie header, or "" if there was none.
        pub set_cookie: String,
        pub headers: axum::http::HeaderMap,
        pub body: String,
    }

    impl Answer {
        /// The part of Set-Cookie that a browser sends back.
        pub fn cookie(&self) -> String {
            self.set_cookie.split(';').next().unwrap().to_string()
        }
    }

    pub const OWNER: &str = "owner@example.com";

    /// Adds a person who already chose the password PASSWORD.
    pub async fn add_person(store: &SqliteStore, role: Role, email: &str) {
        static HASH: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();
        let hash = HASH.get_or_init(async || hash_password(PASSWORD).await.unwrap());
        let user = NewUser {
            name: format!("Test {}", role.label()),
            email: email.to_string(),
            password_hash: hash.await.clone(),
        };
        let database = store.database();
        if role == Role::Admin {
            assert!(database.save_admin(&user).await.unwrap());
            return;
        }
        assert!(store.add_user(role, &user).await.unwrap());
        let (saved, _) = database.user_by_email(email).await.unwrap().unwrap();
        let changed = database.change_password(saved.id, &user.password_hash);
        changed.await.unwrap();
    }

    /// Demo Homes with one owner, and the old pages.
    pub async fn site() -> Site {
        site_with(Frontend::default()).await
    }

    pub async fn site_with(frontend: Frontend) -> Site {
        let dir = temp_dir();
        let store = open_in(&dir).await;
        add_person(&store, Role::Owner, OWNER).await;
        let ai = FakeAi::new();
        let app = App::new(
            store.database(),
            ai.clone(),
            access(),
            fixed_time,
            "https://chat.example.com".to_string(),
            Proxy::ThisComputer,
            frontend,
        );
        Site {
            router: router(app),
            store,
            ai,
            _dir: dir,
        }
    }

    impl Site {
        pub async fn request(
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

        pub async fn get(&self, path: &str, cookie: &str) -> Answer {
            self.request("GET", path, cookie, "", String::new()).await
        }

        /// Opens the chat in a new browser and returns its cookie.
        pub async fn new_visitor(&self) -> String {
            let answer = self
                .request("POST", "/c/demo-homes/session", "", "", String::new())
                .await;
            assert_eq!(answer.status, StatusCode::NO_CONTENT);
            answer.cookie()
        }

        pub async fn say(&self, cookie: &str, text: &str) -> Answer {
            self.say_with_id(cookie, text, &token::new_token()).await
        }

        pub async fn say_with_id(&self, cookie: &str, text: &str, id: &str) -> Answer {
            let body = json!({ "id": id, "text": text }).to_string();
            self.request(
                "POST",
                "/c/demo-homes/messages",
                cookie,
                "application/json",
                body,
            )
            .await
        }

        /// The CSRF token from the hidden field in the dashboard's forms.
        pub async fn csrf(&self, cookie: &str) -> String {
            let page = self.get("/dashboard", cookie).await.body;
            let start = page.find("name=\"csrf\" value=\"").unwrap() + 19;
            page[start..start + 64].to_string()
        }

        pub async fn submit(&self, path: &str, cookie: &str, body: String) -> Answer {
            let kind = "application/x-www-form-urlencoded";
            self.request("POST", path, cookie, kind, body).await
        }

        pub async fn log_in(&self, password: &str) -> Answer {
            self.log_in_as(OWNER, password).await
        }

        pub async fn log_in_as(&self, email: &str, password: &str) -> Answer {
            let form = encode(&[("email", email), ("password", password)]);
            self.submit("/login", "", form).await
        }
    }

    /// Turns inputs into the text that a browser sends for a form.
    pub fn encode(inputs: &[(&str, &str)]) -> String {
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
    pub fn settings_form(csrf: &str, changes: &[(&str, &str)]) -> String {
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

    /// The Connection form, filled in for the fake CRM.
    pub async fn connection_form(site: &Site, csrf: &str, url: &str, action: &str) -> String {
        let fields = site.store.custom_fields().await.unwrap();
        let mapping = connection(url, &fields).mapping;
        let mut inputs = vec![
            ("csrf".to_string(), csrf.to_string()),
            ("mode".to_string(), "connected".to_string()),
            ("url".to_string(), url.to_string()),
            ("crm_key".to_string(), KEY.to_string()),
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
}

#[cfg(test)]
mod tests {
    use super::testing::{PASSWORD, connection_form, encode, settings_form, site};
    use super::*;
    use crate::chat::testing::{PROPOSE, PROPOSE_AND_BOOK};
    use crate::fake_crm::testing::{KEY, Running};
    use crate::store::{self, Contact, Requirements};
    use crate::users::TRIES_PER_ACCOUNT;
    use axum::body::Body;
    use serde_json::Value;
    use tower::ServiceExt;

    // The chat

    #[tokio::test]
    async fn the_chat_page_opens_and_says_it_is_an_ai() {
        let site = site().await;

        let page = site.get("/c/demo-homes", "").await;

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
        let new = || site.request("POST", "/c/demo-homes/session", "", "", String::new());

        let (first, second) = (new().await, new().await);

        assert_ne!(first.cookie(), second.cookie());
        assert_eq!(first.cookie().len(), "__Host-chat-1=".len() + 64);
        for part in ["HttpOnly", "Secure", "SameSite=Lax", "Path=/"] {
            assert!(first.set_cookie.contains(part), "{part} is missing");
        }
        assert!(!first.set_cookie.contains("Max-Age"));

        // The database must hold only the hash, never the cookie itself.
        let token = first.cookie().replace("__Host-chat-1=", "");
        assert_eq!(site.store.lead_for_session(&token).await, Ok(None));
    }

    #[tokio::test]
    async fn a_known_browser_keeps_its_lead_and_its_chat() {
        let site = site().await;
        let cookie = site.new_visitor().await;
        assert_eq!(site.say(&cookie, "Hello").await.status, StatusCode::OK);

        let again = site
            .request("POST", "/c/demo-homes/session", &cookie, "", String::new())
            .await;

        assert_eq!(again.set_cookie, "");
        assert_eq!(site.store.count("SELECT COUNT(*) FROM leads").await, 2);
        let history = site.get("/c/demo-homes/messages", &cookie).await.body;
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
        for text in ["save", "contact", "search", PROPOSE] {
            assert_eq!(site.say(&first, text).await.status, StatusCode::OK);
        }
        let answer = site.say(&second, "Hello").await;

        // Not on the second visitor's page...
        assert!(answer.body.contains("You said: Hello"));
        let history = site.get("/c/demo-homes/messages", &second).await.body;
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

        for cookie in ["", "__Host-chat-1=1", "__Host-chat-1=", "chat=2"] {
            let history = site.get("/c/demo-homes/messages", cookie).await;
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
            .request("POST", "/c/demo-homes/session", "", "", String::new())
            .await;

        assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(answer.set_cookie, "");
    }

    // The dashboard

    #[tokio::test]
    async fn the_dashboard_needs_the_right_password() {
        let site = site().await;
        let visitor = site.new_visitor().await;

        for cookie in ["", "__Host-login=1", &visitor] {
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
        site.submit("/logout", &cookie, format!("csrf={csrf}"))
            .await;

        let page = site.get("/dashboard", &cookie).await;
        assert_eq!(page.status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn password_guessing_is_limited() {
        let site = site().await;
        for _ in 0..TRIES_PER_ACCOUNT {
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
                "INSERT INTO alerts (builder_id, lead_id, reason, summary, created_at)
                 VALUES (1, 2, 'upset', '<img src=x onerror=alert(1)>', '2026-12-22T14:30:00')",
            )
            .await;
        site.store
            .run_sql(
                "INSERT INTO site_visits
                     (builder_id, lead_id, project_id, unit_id, visit_date, visit_time)
                 VALUES (1, 2, 1, 1, '2026-12-23', '16:30:00')",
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
            "/projects",
            "/projects/new",
            "/projects/1",
            "/projects/features",
            "/projects/import",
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
                "INSERT INTO alerts (builder_id, lead_id, reason, summary, created_at)
                 VALUES (1, 1, 'upset', 'Waited too long.', '2026-12-22T14:30:00')",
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
                .uri("/c/demo-homes/session")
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
            "card": "project",
            "name": "Demo Green Heights",
            "area": "Baner",
            "kind": "Apartment",
            "stage": null,
            "possession": null,
            "units": [{
                "name": "2 BHK Flat", "size": null, "price": "from ₹85 lakh", "left": null,
                "features": []
            }],
            "more": 0
        }]);
        assert_eq!(answer["reply"]["cards"], cards);
        let history = site.get("/c/demo-homes/messages", &cookie).await.body;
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
        let price = "Starts ₹5 lakh above your budget";
        assert_eq!(cards[1]["differences"][1], price);
        // The area that the AI typed is on no card.
        assert!(!answer["reply"]["cards"].to_string().contains("<b>"));
    }

    #[tokio::test]
    async fn a_visit_is_booked_only_after_a_yes_and_a_contact() {
        let site = site().await;
        let cookie = site.new_visitor().await;
        let visits = async || site.store.count("SELECT COUNT(*) FROM site_visits").await;

        let answer = site.say(&cookie, PROPOSE).await.body;
        assert!(answer.contains("\"cards\":[]") && answer.contains("\"pending\":false")); // no phone

        site.say(&cookie, "contact").await;
        let answer = site.say(&cookie, PROPOSE_AND_BOOK).await.body;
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
        let page = site.get("/c/demo-homes", "").await.body;
        for part in ["Test Builders", "Tara", "Namaste!", "AI assistant"] {
            assert!(page.contains(part), "{part} is missing");
        }
        assert!(
            site.get("/c/demo-homes/brand.css", "")
                .await
                .body
                .contains("#1d4e89")
        );
        site.say(&visitor, PROPOSE).await; // for Wednesday, which is now closed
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

        for (path, csrf) in [("settings", "wrong"), ("projects", "")] {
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
            .submit("/dashboard/projects/features", &cookie, form.clone())
            .await;
        assert_eq!(answer.status, StatusCode::SEE_OTHER);
        let again = site
            .submit("/dashboard/projects/features", &cookie, form)
            .await;
        assert!(again.body.contains("already used"));
        let field = site.store.custom_fields().await.unwrap().pop().unwrap();
        let field_input = format!("field_{}", field.id);

        let wrong = encode(&[
            csrf,
            ("name", "demo lake view"),
            ("kind", "Plots"),
            ("area", "Baner"),
        ]);
        let answer = site.submit("/dashboard/projects", &cookie, wrong).await;
        assert!(answer.body.contains("already used"));
        let wrong = encode(&[csrf, ("name", "Demo X"), ("stage", "Soon")]);
        let answer = site.submit("/dashboard/projects", &cookie, wrong).await;
        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
        for part in [
            "Area is needed",
            "Choose a project type",
            "Project status must be",
            "Demo X",
        ] {
            assert!(answer.body.contains(part), "{part} is missing");
        }

        let form = encode(&[
            csrf,
            ("name", "Demo Solar Flats"),
            ("kind", "Apartment"),
            ("area", "Baner"),
            ("possession_date", "2027-05-01"),
        ]);
        let answer = site.submit("/dashboard/projects", &cookie, form).await;
        assert_eq!(answer.status, StatusCode::SEE_OTHER);
        assert_eq!(
            answer.headers["location"],
            "/dashboard/projects/11?saved=true"
        );
        // Without a unit type, buyers don't see it yet.
        let answer = site.say(&visitor, "search").await.body;
        assert!(!answer.contains("Demo Solar"));

        let units = "/dashboard/projects/11/units";
        let wrong = encode(&[csrf, ("kind", "Shop"), ("bhk", "2"), ("price_to", "x")]);
        let answer = site.submit(units, &cookie, wrong).await;
        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
        for part in [
            "Price from must be",
            "Price to must be",
            "Shop has no BHK",
            "Unit status must be",
        ] {
            assert!(answer.body.contains(part), "{part} is missing");
        }
        let form = encode(&[
            csrf,
            ("status", "Available"),
            ("kind", "Flat"),
            ("bhk", "2"),
            ("price_from", "75"),
            ("size_sqft", "980"),
            (&field_input, "yes"),
        ]);
        let answer = site.submit(units, &cookie, form.clone()).await;
        assert_eq!(answer.status, StatusCode::SEE_OTHER);
        // The same one again would look the same to a buyer.
        let twice = site.submit(units, &cookie, form).await;
        assert!(twice.body.contains("already has a unit type"));

        // The buyer sees it at once, cheapest first, with the new feature.
        let answer = site.say(&visitor, "search").await.body;
        let answer: Value = serde_json::from_str(&answer).unwrap();
        let card = &answer["reply"]["cards"][0];
        assert_eq!(card["name"], "Demo Solar Flats");
        assert_eq!(card["possession"], "1 May 2027");
        assert_eq!(card["units"][0]["size"], "980 sq ft");
        assert_eq!(card["units"][0]["features"], json!(["Solar <b>panels</b>"]));

        for path in ["projects", "projects/11", "projects/features"] {
            let page = site.get(&format!("/dashboard/{path}"), &cookie).await;
            assert_eq!(page.status, StatusCode::OK);
            assert!(!page.body.contains("<b>panels"), "{path}");
        }
        let missing = site.get("/dashboard/projects/99", &cookie).await;
        assert_eq!(missing.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_sold_property_leaves_the_chat_and_warns_about_booked_visits() {
        let site = site().await;
        let booked = site.new_visitor().await;
        for text in ["contact", PROPOSE, "book"] {
            site.say(&booked, text).await;
        }
        let pending = site.new_visitor().await;
        site.say(&pending, "contact").await;
        site.say(&pending, PROPOSE).await;
        assert!(
            site.get("/c/demo-homes/messages", &pending)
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

        for status in ["Sold out", "Hidden"] {
            let form = encode(&[
                ("csrf", csrf.as_str()),
                ("status", status),
                ("kind", "Flat"),
                ("bhk", "2"),
                ("price_from", "85"),
            ]);
            let path = "/dashboard/projects/1/units/1";
            let answer = site.submit(path, &cookie, form).await;
            assert_eq!(answer.status, StatusCode::SEE_OTHER);

            for path in &pages {
                assert!(
                    site.get(path, &cookie).await.body.contains(warning),
                    "{path}"
                );
            }
            let list = site.get("/dashboard/projects/1", &cookie).await.body;
            assert!(list.contains(&format!("<span class=\"badge\">{status}</span>")));
            // Nobody finds it any more, and Confirm is gone.
            let answer = site.say(&booked, "search").await.body;
            assert!(!answer.contains("Demo Green Heights"));
            let chat = site.get("/c/demo-homes/messages", &pending).await.body;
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
        let villa = "/dashboard/projects/7/units/7";
        let switch = async |on: bool| {
            let mut form = vec![("csrf", csrf.as_str()), ("name", "Garden")];
            form.extend(on.then_some(("active", "yes")));
            let path = format!("/dashboard/projects/features/{}", garden.id);
            let answer = site.submit(&path, &cookie, encode(&form)).await;
            assert_eq!(answer.status, StatusCode::SEE_OTHER);
        };
        let save_villa = async || {
            let form = encode(&[
                ("csrf", csrf.as_str()),
                ("status", "Available"),
                ("kind", "Villa"),
                ("price_from", "275"),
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
        let features = project.unwrap().unwrap().units[0].features.clone();
        assert!(features.iter().any(|f| f.field.id == garden.id));
    }

    // The connection to a CRM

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
                .contains("The connection works. 10 unit types in 7 projects read")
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

        let list = site.get("/dashboard/projects", &cookie).await.body;
        assert!(list.contains("Fake Lotus Heights") && list.contains("₹88.45 lakh"));
        assert!(!list.contains("Demo Green Heights") && !list.contains("Add project"));
        let id = site.store.all_projects().await.unwrap()[0].id;
        let path = format!("/dashboard/projects/{id}");
        let shown = site.get(&path, &cookie).await.body;
        assert!(shown.contains("Copied from your CRM") && !shown.contains("Edit"));
        for path in [
            path.as_str(),
            &format!("{path}/units"),
            &format!("{path}/units/1"),
            "/dashboard/projects",
            "/dashboard/projects/1",
            "/dashboard/projects/import",
            "/dashboard/projects/import/save",
        ] {
            let form = encode(&[
                ("csrf", csrf.as_str()),
                ("name", "Changed"),
                ("kind", "Plots"),
                ("area", "Baner"),
                ("csv", "x"),
            ]);
            let answer = site.submit(path, &cookie, form).await;
            assert_eq!(answer.status, StatusCode::FORBIDDEN);
        }

        // Every page says which mode is on.
        for path in ["", "/leads", "/visits", "/alerts", "/projects", "/settings"] {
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
