//! Which CRM addresses may be used. Builders type these, and our server connects to
//! them. Without these checks somebody could reach our own computer or network.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;

use reqwest::Url;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};

/// Checks an address from the Connection page and returns it without a / at the end.
/// Localhost is only allowed in `dev_mode`.
pub fn check_address(text: &str, dev_mode: bool) -> Result<String, &'static str> {
    let text = text.trim().trim_end_matches('/');
    let url =
        Url::parse(text).map_err(|_| "CRM address must look like https://crm.example.com.")?;
    let host = url.host_str().unwrap_or_default();
    let localhost = dev_mode && is_localhost(host);
    if !(url.scheme() == "https" || (url.scheme() == "http" && localhost)) {
        return Err("CRM address must start with https://.");
    }
    // Url already turns odd ways to write a number, such as 0x7f000001, into 127.0.0.1.
    let is_number = host.starts_with('[') || host.parse::<IpAddr>().is_ok();
    if is_number && !localhost {
        return Err("CRM address must have a name, not only numbers.");
    }
    if !localhost && (host.ends_with("localhost") || !host.contains('.')) {
        return Err(PRIVATE);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Don't put a password in the CRM address. Use the CRM key instead.");
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("CRM address can't have a ? or #.");
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

pub const PRIVATE: &str = "CRM address must be on the internet, not in a private network.";

fn is_localhost(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

/// If this is a normal address on the internet. Everything else is refused: this
/// computer, home and office networks, and the special addresses of cloud providers.
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(ip) => is_public_v4(ip),
            None => is_public_v6(ip),
        },
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let special = match ip.octets() {
        [0 | 10 | 127, ..] => true,
        [100, 64..=127, ..] => true, // shared by internet providers
        [169, 254, ..] => true,      // cloud servers read their secrets here
        [168, 63, 129, 16] => true,  // the same for Azure
        [172, 16..=31, ..] => true,
        [192, 0, 0 | 2, _] => true,
        [192, 88, 99, _] => true,
        [192, 168, ..] => true,
        [198, 18 | 19, ..] => true,
        [198, 51, 100, _] => true,
        [203, 0, 113, _] => true,
        [224..=255, ..] => true,
        _ => false,
    };
    !special
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    match ip.segments() {
        [0x2001, 0..=0x01ff, ..] => false, // tunnels and other special uses
        [0x2001, 0x0db8, ..] => false,     // only for examples
        [0x2002, ..] => false,             // can hide a private IPv4 address
        [0x3fff, 0..=0x0fff, ..] => false,
        [first, ..] => (0x2000..=0x3fff).contains(&first),
    }
}

/// Looks up a name. A type of its own, so tests need no internet.
pub type Lookup =
    fn(String) -> Pin<Box<dyn Future<Output = std::io::Result<Vec<SocketAddr>>> + Send>>;

pub fn lookup(
    name: String,
) -> Pin<Box<dyn Future<Output = std::io::Result<Vec<SocketAddr>>> + Send>> {
    Box::pin(async move { Ok(tokio::net::lookup_host((name, 0)).await?.collect()) })
}

/// Gives the HTTP client the addresses behind a name, but only public ones. The client
/// connects to exactly these, so the answer can't change after the check.
pub struct PublicOnly {
    pub dev_mode: bool,
    pub lookup: Lookup,
}

#[derive(Debug)]
pub struct PrivateAddress;

impl std::fmt::Display for PrivateAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{PRIVATE}")
    }
}

impl std::error::Error for PrivateAddress {}

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        let name = name.as_str().to_string();
        let localhost = self.dev_mode && is_localhost(&name);
        let found = (self.lookup)(name);
        Box::pin(async move {
            let found = found.await?;
            // One private address is enough to refuse the name.
            let ok = |at: &SocketAddr| {
                let ip = at.ip();
                if localhost {
                    ip.is_loopback()
                } else {
                    is_public(ip)
                }
            };
            if !found.iter().all(ok) {
                return Err(PrivateAddress.into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

/// PUBLIC_URL without a / at the end: the website's address that buyers use. It must be
/// https, except on this computer.
pub fn public_url(text: &str) -> Result<String, String> {
    let wrong = || "PUBLIC_URL must look like https://example.com, without a path.".to_string();
    let url = reqwest::Url::parse(text).map_err(|_| wrong())?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1"));
    let right = url.scheme() == "https" || (url.scheme() == "http" && local);
    let plain = url.path() == "/" && url.query().is_none() && url.fragment().is_none();
    if !right || !plain || !url.username().is_empty() || url.password().is_some() {
        return Err(wrong());
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_safe_addresses_are_accepted() {
        let https = "https://crm.example.com/api";
        for dev_mode in [false, true] {
            assert_eq!(
                check_address("https://crm.example.com/api/", dev_mode),
                Ok(https.to_string())
            );
            for wrong in [
                "",
                "crm.example.com",
                "http://crm.example.com",
                "http://localhost.example.com",
                "http://localhost@example.com",
                "https://user:secret@example.com",
                "https://192.168.1.1",
                "https://[fd00::1]/api",
                "https://[::ffff:10.0.0.1]/api",
                "https://169.254.169.254/latest",
                "https://3232235777/",
                "https://0x0a000001/",
                "https://intranet/api",
                "https://app.localhost/api",
                "ftp://localhost/file",
                "https://example.com/?key=1",
            ] {
                assert!(check_address(wrong, dev_mode).is_err(), "accepted {wrong}");
            }
        }
    }

    #[test]
    fn localhost_needs_dev_mode() {
        for address in [
            "http://localhost:4000/api",
            "http://127.0.0.1:4000",
            "https://localhost",
            "https://[::1]:4000/api",
            "https://127.1:4000",
            "https://2130706433",
        ] {
            assert!(check_address(address, true).is_ok(), "refused {address}");
            assert!(check_address(address, false).is_err(), "accepted {address}");
        }
    }

    #[test]
    fn only_internet_addresses_are_public() {
        for private in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "127.0.0.1",
            "168.63.129.16",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::127.0.0.1",
            "64:ff9b::a00:1",
            "2002:a00:1::",
            "2001:0:1::",
            "2001:db8::1",
            "fc00::1",
            "fd00:ec2::254",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(!is_public(private.parse().unwrap()), "{private}");
        }
        for public in ["8.8.8.8", "172.32.0.1", "100.128.0.1", "2606:4700::1111"] {
            assert!(is_public(public.parse().unwrap()), "{public}");
        }
    }

    #[tokio::test]
    async fn a_name_that_leads_to_a_private_address_is_refused() {
        fn answers(
            name: String,
        ) -> Pin<Box<dyn Future<Output = std::io::Result<Vec<SocketAddr>>> + Send>> {
            let ips: &[&str] = match name.as_str() {
                "good.example.com" => &["8.8.8.8:0"],
                "mixed.example.com" => &["8.8.8.8:0", "10.0.0.5:0"],
                "localhost" => &["127.0.0.1:0"],
                _ => &["127.0.0.1:0"],
            };
            let found = ips.iter().map(|ip| ip.parse().unwrap()).collect();
            Box::pin(async move { Ok(found) })
        }
        let check = async |name: &str, dev_mode| {
            let names = PublicOnly {
                dev_mode,
                lookup: answers,
            };
            names.resolve(name.parse().unwrap()).await.is_ok()
        };

        assert!(check("good.example.com", false).await);
        assert!(!check("mixed.example.com", false).await);
        // Dev mode allows the name localhost, not every name that leads there.
        assert!(!check("evil.example.com", true).await);
        assert!(check("localhost", true).await);
        assert!(!check("localhost", false).await);
    }

    #[test]
    fn the_public_address_must_be_a_plain_website() {
        let read = |text: &str| public_url(text).ok();
        assert_eq!(read("https://example.com/").unwrap(), "https://example.com");
        assert_eq!(
            read("http://localhost:3000").unwrap(),
            "http://localhost:3000"
        );
        for text in [
            "",
            "example.com",
            "http://example.com",
            "https://example.com/c/demo",
            "https://a:b@example.com",
            "https://example.com?x=1",
            "javascript:alert(1)",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
    }
}
