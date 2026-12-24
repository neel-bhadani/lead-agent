//! What is different when the app runs online, for example on Railway. The host says so by
//! setting PORT. Without PORT the server is only for this computer.

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

/// Only this computer can connect directly. Codespaces forwards the port for us.
const THIS_COMPUTER: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 3000);

/// Open requests may take this long after the stop signal.
pub const TIME_TO_FINISH: Duration = Duration::from_secs(10);

/// Who tells us the real address of a visitor (the setting TRUSTED_PROXY).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Proxy {
    /// Only a proxy on this computer, such as the one of Codespaces.
    ThisComputer,
    /// Railway's public edge. It replaces X-Real-IP, so a visitor can't make one up.
    Railway,
}

impl Proxy {
    pub fn new(text: &str) -> Result<Self, String> {
        match text.trim() {
            "" => Ok(Self::ThisComputer),
            "railway" => Ok(Self::Railway),
            _ => Err("TRUSTED_PROXY must be empty or railway.".to_string()),
        }
    }
}

/// Where the server listens, and if it is online. `port` is the setting PORT, or "".
pub fn listen_on(port: &str) -> Result<(SocketAddr, bool), String> {
    let port = port.trim();
    if port.is_empty() {
        return Ok((THIS_COMPUTER, false));
    }
    match port.parse() {
        Ok(port) if port > 0 => Ok(((Ipv4Addr::UNSPECIFIED, port).into(), true)),
        _ => Err("PORT must be a number from 1 to 65535.".to_string()),
    }
}

/// Settings that are fine on your own computer, but not for real visitors.
pub fn check_settings(public_url: &str, master_key: &str, dev_mode: bool) -> Result<(), String> {
    let mut wrong = Vec::new();
    if !public_url.starts_with("https://") {
        wrong.push("Set PUBLIC_URL to the website's address. It must start with https://.");
    }
    if master_key.is_empty() {
        wrong.push("Set MASTER_KEY. Make one with: openssl rand -hex 32");
    }
    if dev_mode {
        wrong.push("Set DEV_MODE to off, or remove it.");
    }
    if wrong.is_empty() {
        return Ok(());
    }
    let list = wrong.join("\n  - ");
    Err(format!(
        "PORT is set, so this app runs online. Change this first:\n  - {list}"
    ))
}

/// Rust normally logs the text of a crash, and that can have a part of a buyer's message.
/// Online only the place in our code is logged.
pub fn log_only_the_place_of_a_crash() {
    std::panic::set_hook(Box::new(|crash| match crash.location() {
        Some(place) => eprintln!("The program had a bug at {place}."),
        None => eprintln!("The program had a bug."),
    }));
}

/// Waits for Ctrl+C, or for SIGTERM, which a host sends before it stops the program.
pub async fn stop_signal() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}

/// Serves until `stop`. Then no new requests are accepted, and the open ones get `time` to
/// finish.
pub async fn serve(
    listener: tokio::net::TcpListener,
    router: axum::Router,
    stop: impl Future<Output = ()> + Send + 'static,
    time: Duration,
) -> std::io::Result<()> {
    let (stopping, stopped) = tokio::sync::oneshot::channel();
    // The login limits need the visitor's address.
    let app = router.into_make_service_with_connect_info::<SocketAddr>();
    let server = axum::serve(listener, app).with_graceful_shutdown(async move {
        stop.await;
        println!("Stopping. Open requests can still finish.");
        let _ = stopping.send(());
    });
    let too_late = async {
        let _ = stopped.await;
        tokio::time::sleep(time).await;
    };
    tokio::select! {
        result = server => result,
        () = too_late => {
            println!("Some requests took too long and were cut off.");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;

    #[test]
    fn without_a_port_only_this_computer_can_connect() {
        for port in ["", "  "] {
            let (address, online) = listen_on(port).unwrap();
            assert_eq!(
                (address.to_string().as_str(), online),
                ("127.0.0.1:3000", false)
            );
        }
        let (address, online) = listen_on("8080").unwrap();
        assert_eq!(
            (address.to_string().as_str(), online),
            ("0.0.0.0:8080", true)
        );
        for wrong in ["0", "65536", "-1", "abc", "80 80", "8080/"] {
            assert!(listen_on(wrong).unwrap_err().contains("PORT"), "{wrong}");
        }
    }

    #[test]
    fn only_railway_can_be_a_trusted_proxy() {
        assert_eq!(Proxy::new(""), Ok(Proxy::ThisComputer));
        assert_eq!(Proxy::new("railway"), Ok(Proxy::Railway));
        for wrong in ["yes", "Railway", "*", "cloudflare"] {
            assert!(Proxy::new(wrong).unwrap_err().contains("TRUSTED_PROXY"));
        }
    }

    #[test]
    fn online_the_settings_must_be_safe() {
        let url = "https://example.com";
        assert_eq!(check_settings(url, "key", false), Ok(()));
        let error = |url, key, dev_mode| check_settings(url, key, dev_mode).unwrap_err();
        assert!(error("", "key", false).contains("PUBLIC_URL"));
        assert!(error("http://localhost:3000", "key", false).contains("PUBLIC_URL"));
        assert!(error(url, "", false).contains("MASTER_KEY"));
        assert!(error(url, "key", true).contains("DEV_MODE"));
        // All of them at once, and never the key itself.
        let all = error("http://example.com", "", true);
        assert!(
            ["PUBLIC_URL", "MASTER_KEY", "DEV_MODE"]
                .iter()
                .all(|name| all.contains(name))
        );
        assert!(!error("", "secret-key", true).contains("secret-key"));
    }

    /// A server with one slow page. Returns what a visitor got who asked before the stop, and
    /// how long the server took to stop.
    async fn stop_during_a_request(page: Duration, time: Duration) -> (bool, Duration) {
        let router = axum::Router::new().route(
            "/",
            get(move || async move {
                tokio::time::sleep(page).await;
                "done"
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let stopped = async { stopped.await.unwrap() };
        let server = tokio::spawn(serve(listener, router, stopped, time));
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let open = tokio::spawn(client.get(&url).send());
        tokio::time::sleep(Duration::from_millis(200)).await;

        let start = std::time::Instant::now();
        stop.send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let new = reqwest::Client::builder().no_proxy().build().unwrap();
        assert!(new.get(&url).send().await.is_err(), "a new request");
        server.await.unwrap().unwrap();
        let took = start.elapsed();
        (open.await.unwrap().is_ok(), took)
    }

    #[tokio::test]
    async fn an_open_request_can_finish_before_the_server_stops() {
        let page = Duration::from_millis(600);
        let (answered, took) = stop_during_a_request(page, Duration::from_secs(5)).await;
        assert!(answered && took < Duration::from_secs(3), "{took:?}");
    }

    #[tokio::test]
    async fn a_request_that_never_ends_does_not_hold_up_the_stop() {
        let page = Duration::from_secs(60);
        let (_, took) = stop_during_a_request(page, Duration::from_millis(300)).await;
        assert!(took < Duration::from_secs(3), "{took:?}");
    }
}
