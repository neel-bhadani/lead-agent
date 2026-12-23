//! Who may log in: roles, passwords and the limits against guessing.

use std::collections::{BTreeSet, HashMap};
use std::hash::Hash;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::{Argon2, PasswordHash};
use tokio::sync::Semaphore;

use crate::chat::{RecentTimes, lock};
use crate::token;

pub const MIN_PASSWORD: usize = 12;
const MAX_PASSWORD: usize = 200;
const MAX_EMAIL: usize = 200;
/// Each password check needs about 19 MB of memory, so only a few run at a time.
static CHECKS: Semaphore = Semaphore::const_new(4);

const GUESSING_WINDOW: Duration = Duration::from_secs(15 * 60);
pub const TRIES_PER_ACCOUNT: usize = 5;
pub const TRIES_PER_ADDRESS: usize = 30;

/// Later ones may do everything that earlier ones may. The platform admin is not part
/// of that: an admin has no builder, so builder pages have nothing to show.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub enum Role {
    Staff,
    Owner,
    Admin,
}

impl Role {
    pub const ALL: [Self; 3] = [Self::Staff, Self::Owner, Self::Admin];

    pub fn key(&self) -> &'static str {
        match self {
            Self::Staff => "staff",
            Self::Owner => "owner",
            Self::Admin => "admin",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Staff => "Sales staff",
            Self::Owner => "Owner",
            Self::Admin => "Platform admin",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.key() == key)
    }
}

/// The projects that a person may see on the dashboard.
#[derive(Debug, Clone, PartialEq)]
pub enum Access {
    All,
    /// Only for sales staff.
    Only(BTreeSet<u32>),
}

impl Access {
    pub fn allows(&self, project_id: u32) -> bool {
        match self {
            Self::All => true,
            Self::Only(projects) => projects.contains(&project_id),
        }
    }
}

/// The email address in lower case, or None if it can't be one.
pub fn check_email(text: &str) -> Option<String> {
    let email = text.trim().to_lowercase();
    let (name, domain) = email.split_once('@')?;
    let ok = !name.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains('@')
        && email.chars().count() <= MAX_EMAIL
        && !email.chars().any(|c| c.is_whitespace() || c.is_control());
    ok.then_some(email)
}

/// Checks a password that somebody chose.
pub fn check_password(password: &str, email: &str) -> Result<(), String> {
    let length = password.chars().count();
    if length < MIN_PASSWORD {
        return Err(format!(
            "The password needs at least {MIN_PASSWORD} characters."
        ));
    }
    if length > MAX_PASSWORD {
        return Err(format!(
            "The password can have at most {MAX_PASSWORD} characters."
        ));
    }
    if password.to_lowercase().contains(&email.to_lowercase()) {
        return Err("The password can't contain the email address.".to_string());
    }
    Ok(())
}

/// A random password that the user must replace at the first login.
pub fn starting_password() -> String {
    // 80 random bits, in groups that are easy to type.
    let token = token::new_token();
    let parts: Vec<&str> = (0..5).map(|i| &token[i * 4..i * 4 + 4]).collect();
    parts.join("-")
}

/// Like password_hash() in PHP with PASSWORD_ARGON2ID: the salt is part of the result.
pub async fn hash_password(password: &str) -> Result<String, &'static str> {
    let password = password.to_string();
    slow(move || {
        let hash = Argon2::default().hash_password(password.as_bytes());
        hash.map(|hash| hash.to_string()).ok()
    })
    .await
    .flatten()
    .ok_or("The password could not be saved.")
}

/// Like password_verify() in PHP. Without a hash it does the same work and says no, so
/// the time doesn't tell which email addresses have an account.
pub async fn password_matches(password: &str, hash: Option<String>) -> bool {
    if password.chars().count() > MAX_PASSWORD {
        return false;
    }
    let password = password.to_string();
    slow(move || match hash {
        Some(hash) => PasswordHash::new(&hash).is_ok_and(|hash| {
            let password = password.as_bytes();
            Argon2::default().verify_password(password, &hash).is_ok()
        }),
        None => {
            let _ = Argon2::default().hash_password(password.as_bytes());
            false
        }
    })
    .await
    .unwrap_or(false)
}

/// Runs slow work on its own thread, so chats go on meanwhile.
async fn slow<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let _place = CHECKS.acquire().await.ok()?;
    tokio::task::spawn_blocking(work).await.ok()
}

/// Counts login tries for each account and each network address.
#[derive(Default)]
pub struct LoginLimits {
    accounts: Mutex<HashMap<String, RecentTimes>>,
    addresses: Mutex<HashMap<String, RecentTimes>>,
}

impl LoginLimits {
    /// Counts this try. False if there were too many. The address comes first, so one
    /// address can't fill the memory with made-up accounts.
    pub fn allow(&self, email: &str, address: &str, now: Instant) -> bool {
        allow(&self.addresses, address.to_string(), TRIES_PER_ADDRESS, now)
            && allow(&self.accounts, token::hash(email), TRIES_PER_ACCOUNT, now)
    }

    /// After the right password, earlier mistakes no longer count for the account.
    pub fn succeeded(&self, email: &str) {
        lock(&self.accounts).remove(&token::hash(email));
    }
}

fn allow<K: Eq + Hash>(
    tries: &Mutex<HashMap<K, RecentTimes>>,
    key: K,
    limit: usize,
    now: Instant,
) -> bool {
    let mut tries = lock(tries);
    tries.retain(|_, times| times.is_used(GUESSING_WINDOW, now));
    let times = tries.entry(key).or_default();
    times.allow_in(GUESSING_WINDOW, limit, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn passwords_are_hashed_with_argon2_and_a_salt() {
        let first = hash_password("correct horse battery").await.unwrap();
        let second = hash_password("correct horse battery").await.unwrap();

        assert!(first.starts_with("$argon2id$"));
        assert_ne!(first, second);
        assert!(password_matches("correct horse battery", Some(first.clone())).await);
        assert!(!password_matches("Correct horse battery", Some(first)).await);
        assert!(!password_matches("anything", None).await);
        assert!(!password_matches("anything", Some("broken".to_string())).await);
    }

    #[test]
    fn weak_passwords_and_wrong_emails_are_refused() {
        assert!(check_password("short", "a@example.com").is_err());
        assert!(check_password("my a@example.com", "a@example.com").is_err());
        assert!(check_password("correct horse battery", "a@example.com").is_ok());
        assert_eq!(
            check_email(" Owner@Example.com "),
            Some("owner@example.com".to_string())
        );
        for wrong in [
            "",
            "owner",
            "@example.com",
            "a@b",
            "a b@example.com",
            "a@b@c.d",
        ] {
            assert_eq!(check_email(wrong), None, "{wrong}");
        }
        assert_ne!(starting_password(), starting_password());
        assert!(starting_password().len() >= MIN_PASSWORD);
    }

    #[test]
    fn tries_are_limited_per_account_and_per_address() {
        let limits = LoginLimits::default();
        let now = Instant::now();
        for _ in 0..TRIES_PER_ACCOUNT {
            assert!(limits.allow("a@example.com", "one", now));
        }
        // From any address, but only for this account.
        assert!(!limits.allow("a@example.com", "two", now));
        assert!(limits.allow("b@example.com", "one", now));
        assert!(limits.allow("a@example.com", "one", now + GUESSING_WINDOW));

        let limits = LoginLimits::default();
        for i in 0..TRIES_PER_ADDRESS {
            assert!(limits.allow(&format!("{i}@example.com"), "one", now));
        }
        assert!(!limits.allow("new@example.com", "one", now));
        assert!(limits.allow("new@example.com", "two", now));
    }
}
