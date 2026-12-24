//! Tests for the JSON API and for serving the React pages.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::frontend::Frontend;
use crate::sqlite::testing::temp_dir;
use crate::store::LeadStore;
use crate::users::{Role, TRIES_PER_ACCOUNT};
use crate::web::testing::{Answer, OWNER, PASSWORD, Site, add_person, encode, site, site_with};

const STAFF: &str = "staff@example.com";
const ADMIN: &str = "admin@example.com";
const VILLA_OWNER: &str = "villa-owner@example.com";
const NEW: &str = "my own fake password";
const JSON: &str = "application/json";

/// Sends JSON like the React pages do. `csrf` is the header, or "" for none.
pub async fn send(site: &Site, path: &str, cookie: &str, csrf: &str, body: Value) -> Answer {
    send_with(site, path, cookie, &[("x-csrf-token", csrf)], JSON, body).await
}

async fn send_with(
    site: &Site,
    path: &str,
    cookie: &str,
    headers: &[(&str, &str)],
    kind: &str,
    body: Value,
) -> Answer {
    let mut request = Request::post(path)
        .header("cookie", cookie)
        .header("content-type", kind);
    for (name, value) in headers.iter().filter(|(_, value)| !value.is_empty()) {
        request = request.header(*name, *value);
    }
    let request = request.body(Body::from(body.to_string())).unwrap();
    let response = site.router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let set_cookie = headers.get("set-cookie");
    let bytes = axum::body::to_bytes(response.into_body(), 1_000_000);
    Answer {
        status,
        set_cookie: set_cookie.map_or("", |c| c.to_str().unwrap()).to_string(),
        body: String::from_utf8(bytes.await.unwrap().into()).unwrap(),
        headers,
    }
}

pub fn json_of(answer: &Answer) -> Value {
    serde_json::from_str(&answer.body).unwrap_or_else(|_| panic!("not JSON: {}", answer.body))
}

pub async fn log_in(site: &Site, email: &str, password: &str) -> Answer {
    let body = json!({ "email": email, "password": password });
    send(site, "/api/login", "", "", body).await
}

async fn session(site: &Site, cookie: &str) -> Value {
    let answer = site.get("/api/session", cookie).await;
    assert_eq!(answer.status, StatusCode::OK);
    json_of(&answer)
}

pub async fn csrf(site: &Site, cookie: &str) -> String {
    session(site, cookie).await["csrf"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn a_login_gives_only_a_protected_cookie() {
    let site = site().await;
    let answer = log_in(&site, &format!(" {} ", OWNER.to_uppercase()), PASSWORD).await;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(json_of(&answer), json!({ "next": "/dashboard" }));
    for part in [
        "__Host-login=",
        "HttpOnly",
        "Secure",
        "SameSite=Lax",
        "Path=/",
    ] {
        assert!(answer.set_cookie.contains(part), "{part} is missing");
    }
    // JavaScript never gets the login itself.
    let cookie = answer.cookie();
    let secret = cookie.split('=').nth(1).unwrap();
    assert!(!answer.body.contains(secret));
    assert_eq!(answer.headers["cache-control"], "no-store");

    let session = site.get("/api/session", &cookie).await;
    assert!(!session.body.contains(secret) && !session.body.contains("argon2"));
    let session = json_of(&session);
    assert_eq!(session["email"], OWNER);
    assert_eq!(session["home"], "/dashboard");
    // The old pages know this login too, with the same token.
    assert_eq!(session["csrf"], json!(site.csrf(&cookie).await));
}

#[tokio::test]
async fn a_wrong_password_an_unknown_address_and_a_switched_off_person_look_the_same() {
    let site = site().await;
    add_person(&site.store, Role::Staff, STAFF).await;
    site.store
        .run_sql("UPDATE users SET active = 0 WHERE role = 'staff'")
        .await;
    let wrong = log_in(&site, OWNER, "wrong").await;
    let unknown = log_in(&site, "nobody@example.com", PASSWORD).await;
    let off = log_in(&site, STAFF, PASSWORD).await;
    for answer in [&wrong, &unknown, &off] {
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
        assert_eq!(answer.set_cookie, "");
        assert_eq!(answer.body, wrong.body);
    }
    let text = "The email address or password is not right.";
    assert_eq!(json_of(&wrong)["error"], text);
}

#[tokio::test]
async fn the_form_and_the_api_share_the_limit_for_wrong_passwords() {
    let site = site().await;
    for i in 0..TRIES_PER_ACCOUNT {
        match i % 2 {
            0 => log_in(&site, OWNER, "wrong").await,
            _ => site.log_in("wrong").await,
        };
    }
    let answer = log_in(&site, OWNER, PASSWORD).await;
    assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(answer.set_cookie, "");
    let form = site.log_in(PASSWORD).await;
    assert_eq!(form.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn each_role_opens_only_its_own_pages() {
    let site = site().await;
    site.store.database().seed().await.unwrap();
    let villas = site.store.database().builder(2);
    add_person(&site.store, Role::Staff, STAFF).await;
    add_person(&site.store, Role::Admin, ADMIN).await;
    add_person(&villas, Role::Owner, VILLA_OWNER).await;

    let ok = StatusCode::OK;
    let (no, moved) = (StatusCode::FORBIDDEN, StatusCode::SEE_OTHER);
    for (email, role, home, [dashboard, settings, admin]) in [
        (OWNER, "owner", "/dashboard", [ok, ok, no]),
        (STAFF, "staff", "/dashboard", [ok, no, no]),
        // An admin sees numbers only, so the dashboard sends them away.
        (ADMIN, "admin", "/admin", [moved, moved, ok]),
    ] {
        let answer = log_in(&site, email, PASSWORD).await;
        assert_eq!(json_of(&answer)["next"], home);
        let cookie = answer.cookie();
        let session = session(&site, &cookie).await;
        assert_eq!(
            (&session["role"], &session["home"]),
            (&json!(role), &json!(home))
        );
        for (path, expected) in [
            ("/dashboard", dashboard),
            ("/dashboard/settings", settings),
            ("/admin", admin),
        ] {
            let status = site.get(path, &cookie).await.status;
            assert_eq!(status, expected, "{role} {path}");
        }
    }

    // The builder comes from the person, whatever the request says.
    let body = json!({ "email": VILLA_OWNER, "password": PASSWORD, "builder_id": 1 });
    let cookie = send(&site, "/api/login", "", "", body).await.cookie();
    let page = site.get("/dashboard", &cookie).await.body;
    assert!(page.contains("Demo Villas") && !page.contains("Demo Homes"));
}

#[tokio::test]
async fn nothing_changes_without_the_right_csrf_token() {
    let site = site().await;
    let cookie = log_in(&site, OWNER, PASSWORD).await.cookie();
    let other = log_in(&site, OWNER, PASSWORD).await.cookie();
    let others_token = csrf(&site, &other).await;
    let new = json!({ "old": PASSWORD, "new": NEW, "again": NEW });
    for path in ["/api/logout", "/api/password"] {
        // None, a made-up one, and the one of another login.
        for token in ["", "wrong", &others_token] {
            let answer = send(&site, path, &cookie, token, new.clone()).await;
            assert_eq!(answer.status, StatusCode::FORBIDDEN, "{path}");
            assert_eq!(answer.set_cookie, "");
        }
        // It doesn't count in the body, and nobody gets in without a cookie.
        let mut body = new.clone();
        body["csrf"] = json!(csrf(&site, &cookie).await);
        let answer = send(&site, path, &cookie, "", body).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{path}");
        let answer = send(&site, path, "", &others_token, new.clone()).await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    assert_eq!(session(&site, &cookie).await["email"], OWNER);
    assert_eq!(log_in(&site, OWNER, PASSWORD).await.status, StatusCode::OK);
}

#[tokio::test]
async fn another_website_cannot_use_the_api() {
    let site = site().await;
    let body = json!({ "email": OWNER, "password": PASSWORD });
    let from = [("sec-fetch-site", "cross-site")];
    let answer = send_with(&site, "/api/login", "", &from, JSON, body.clone()).await;
    assert_eq!(answer.status, StatusCode::FORBIDDEN);
    // An old browser without that header can only send a plain form from another website.
    let answer = send_with(&site, "/api/login", "", &[], "text/plain", body).await;
    assert_eq!(answer.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(answer.set_cookie, "");
}

#[tokio::test]
async fn logging_out_ends_the_login() {
    let site = site().await;
    let cookie = log_in(&site, OWNER, PASSWORD).await.cookie();
    let token = csrf(&site, &cookie).await;
    let answer = send(&site, "/api/logout", &cookie, &token, json!({})).await;
    assert_eq!(json_of(&answer)["next"], "/login");
    assert!(answer.set_cookie.contains("Max-Age=0"));
    for path in ["/api/session", "/dashboard"] {
        let status = site.get(path, &cookie).await.status;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn a_starting_password_must_be_changed_first() {
    let site = site().await;
    site.store.run_sql("UPDATE users SET must_change = 1").await;
    let answer = log_in(&site, OWNER, PASSWORD).await;
    assert_eq!(json_of(&answer)["next"], "/password");
    let cookie = answer.cookie();
    assert_eq!(session(&site, &cookie).await["must_change"], true);
    let page = site.get("/dashboard", &cookie).await;
    assert_eq!(page.headers["location"], "/password");

    let token = csrf(&site, &cookie).await;
    let change = async |old: &str, new: &str, again: &str| {
        let body = json!({ "old": old, "new": new, "again": again });
        send(&site, "/api/password", &cookie, &token, body).await
    };
    for (old, new, again, field) in [
        (PASSWORD, "short", "short", "new"),
        (PASSWORD, NEW, "another fake password", "again"),
        (PASSWORD, PASSWORD, PASSWORD, "new"),
        ("wrong", NEW, NEW, "old"),
    ] {
        let answer = change(old, new, again).await;
        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(json_of(&answer)["field"], field);
        assert_eq!(answer.set_cookie, "");
    }
    let changed = change(PASSWORD, NEW, NEW).await;
    assert_eq!(json_of(&changed)["next"], "/dashboard");
    // The old login and password are gone, and the new login works.
    let old = site.get("/api/session", &cookie).await;
    assert_eq!(old.status, StatusCode::UNAUTHORIZED);
    let old = log_in(&site, OWNER, PASSWORD).await;
    assert_eq!(old.status, StatusCode::UNAUTHORIZED);
    let page = site.get("/dashboard", &changed.cookie()).await;
    assert_eq!(page.status, StatusCode::OK);
}

// The built files

/// A small fake build, so the tests don't need Node.
pub async fn site_with_react() -> Site {
    let dir = temp_dir();
    let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
    std::fs::create_dir(dir.path().join("assets")).unwrap();
    write("index.html", "<div id=\"root\"></div>");
    write("secret.txt", "not for the web");
    write("assets/app-1.js", "plain script");
    write("assets/app-1.js.br", "small script");
    write("assets/notes.txt", "not for the web");
    site_with(Frontend::load(dir.path())).await
}

#[tokio::test]
async fn react_replaces_some_pages_and_the_others_stay() {
    let site = site_with_react().await;
    let react = |answer: &Answer| answer.body == "<div id=\"root\"></div>";
    for path in ["/", "/login"] {
        let page = site.get(path, "").await;
        assert!(page.status == StatusCode::OK && react(&page), "{path}");
        assert_eq!(page.headers["cache-control"], "no-store");
        let policy = page.headers["content-security-policy"].to_str().unwrap();
        assert!(policy.contains("script-src 'self'") && !policy.contains("unsafe"));
    }
    // Private pages still say no, and show the new login page.
    for path in ["/password", "/dashboard", "/dashboard/leads/1", "/admin"] {
        let page = site.get(path, "").await;
        assert!(
            page.status == StatusCode::UNAUTHORIZED && react(&page),
            "{path}"
        );
    }
    let cookie = log_in(&site, OWNER, PASSWORD).await.cookie();
    assert!(react(&site.get("/password", &cookie).await));
    let login = site.get("/login", &cookie).await;
    assert_eq!(login.headers["location"], "/dashboard");
    // The first pages of the dashboard have their own test in dashboard_api_tests.rs.
    assert!(react(&site.get("/dashboard", &cookie).await));
    for path in ["/dashboard/projects", "/dashboard/settings"] {
        let page = site.get(path, &cookie).await;
        assert!(page.body.contains("Demo Homes"), "{path}");
    }
    let chat = site.get("/c/demo-homes", "").await;
    assert!(chat.body.contains("AI assistant"));
    // The old forms still work next to the new pages.
    let form = encode(&[("email", OWNER), ("password", PASSWORD)]);
    let answer = site.submit("/login", "", form).await;
    assert_eq!(answer.status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn the_main_page_comes_with_its_text_and_only_at_its_own_address() {
    let dir = temp_dir();
    let text = "<h1>All the text</h1>";
    std::fs::write(dir.path().join("index.html"), "<div id=\"root\"></div>").unwrap();
    std::fs::write(dir.path().join("landing.html"), text).unwrap();
    let site = site_with(Frontend::load(dir.path())).await;
    let page = site.get("/", "").await;
    assert!(page.status == StatusCode::OK && page.body == text);
    assert!(page.headers.contains_key("content-security-policy"));
    for path in ["/login", "/dashboard"] {
        assert!(!site.get(path, "").await.body.contains(text), "{path}");
    }
}

#[tokio::test]
async fn health_says_only_if_the_database_can_be_read() {
    let site = site_with_react().await;
    let leads = site.store.all_leads().await.unwrap().len();
    let answer = site.get("/health", "").await;
    assert_eq!(
        (answer.status, answer.body.as_str()),
        (StatusCode::OK, "ok")
    );
    assert!(!answer.headers.contains_key("set-cookie"));
    assert_eq!(site.store.all_leads().await.unwrap().len(), leads);

    site.store.pool().close().await;
    let answer = site.get("/health", "").await;
    assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(answer.body, "not working");
}

#[tokio::test]
async fn an_unknown_address_gets_a_page_and_the_api_keeps_json() {
    let site = site_with_react().await;
    let cookie = log_in(&site, OWNER, PASSWORD).await.cookie();
    let first = site.get("/nothing-here", "").await;
    assert!(first.body.contains("This page does not exist"));
    assert!(first.body.contains("href=\"/\""));
    assert!(first.headers.contains_key("content-security-policy"));
    // Exactly the same page everywhere and for everybody: it gives nothing away.
    for path in [
        "/nothing-here",
        "/login/",
        "/c/demo-homes/nothing",
        "/c/no-such-builder/nothing",
        "/dashboard/nothing",
        "/dashboard/leads/1/nothing",
        "/dashboard/leads/999999/nothing",
        "/admin/nothing",
    ] {
        for cookie in ["", &cookie] {
            let page = site.get(path, cookie).await;
            assert_eq!(page.status, StatusCode::NOT_FOUND, "{path}");
            assert_eq!(page.body, first.body, "{path}");
        }
    }
    for path in ["/api/nothing", "/api/dashboard/nothing"] {
        let answer = site.get(path, "").await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(answer.body, r#"{"error":"This address does not exist."}"#);
    }
}

#[tokio::test]
async fn only_the_built_files_are_served() {
    let site = site_with_react().await;
    let file = site.get("/assets/app-1.js", "").await;
    assert_eq!(file.body, "plain script");
    assert!(
        file.headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/javascript")
    );
    assert!(
        file.headers["cache-control"]
            .to_str()
            .unwrap()
            .contains("immutable")
    );
    assert_eq!(file.headers["x-content-type-options"], "nosniff");

    let request = Request::get("/assets/app-1.js").header("accept-encoding", "gzip, br");
    let request = request.body(Body::empty()).unwrap();
    let small = site.router.clone().oneshot(request).await.unwrap();
    assert_eq!(small.headers()["content-encoding"], "br");

    for name in [
        "app-1.js.br",
        "notes.txt",
        "missing.js",
        "..%2Fsecret.txt",
        "..%2F..%2FCargo.toml",
        "%2Fetc%2Fpasswd",
    ] {
        let answer = site.get(&format!("/assets/{name}"), "").await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{name}");
        assert_eq!(answer.body, "");
    }
}

#[test]
fn a_missing_build_is_no_problem() {
    let dir = temp_dir();
    assert!(!Frontend::load(dir.path()).is_built());
    assert!(!Frontend::load(&dir.path().join("nothing")).is_built());
}
