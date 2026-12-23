//! Encrypts the builders' CRM keys with MASTER_KEY from .env, like Crypt::encrypt() with
//! APP_KEY in Laravel.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

const NONCE_BYTES: usize = 24;

/// It has no `Debug` on purpose, so it can't be printed by accident.
#[derive(Clone)]
pub struct MasterKey(XChaCha20Poly1305);

impl MasterKey {
    /// `text` is MASTER_KEY: 64 characters from 0-9 and a-f. None if it is not set.
    pub fn new(text: &str) -> Result<Option<Self>, String> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let wrong = || "MASTER_KEY must have 64 characters from 0-9 and a-f.".to_string();
        if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(wrong());
        }
        let mut key = [0; 32];
        for (i, byte) in key.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).map_err(|_| wrong())?;
        }
        Ok(Some(Self(XChaCha20Poly1305::new(&key.into()))))
    }

    /// Encrypts `secret`. It can only be opened again with the same `label`.
    pub fn lock(&self, label: &str, secret: &str) -> Option<Vec<u8>> {
        // A new random number each time, so the same key never looks the same twice.
        let mut nonce = [0; NONCE_BYTES];
        getrandom::fill(&mut nonce).ok()?;
        let payload = Payload {
            msg: secret.as_bytes(),
            aad: label.as_bytes(),
        };
        let locked = self.0.encrypt(&XNonce::from(nonce), payload).ok()?;
        Some([nonce.as_slice(), &locked].concat())
    }

    /// None if MASTER_KEY or the label is another one, or if somebody changed the data.
    pub fn unlock(&self, label: &str, locked: &[u8]) -> Option<String> {
        let (nonce, locked) = locked.split_first_chunk::<NONCE_BYTES>()?;
        let payload = Payload {
            msg: locked,
            aad: label.as_bytes(),
        };
        let secret = self.0.decrypt(&XNonce::from(*nonce), payload).ok()?;
        String::from_utf8(secret).ok()
    }
}

/// Helpers for tests in any file.
#[cfg(test)]
pub mod testing {
    use super::MasterKey;

    pub fn master_key() -> Option<MasterKey> {
        MasterKey::new(&"0123456789abcdef".repeat(4)).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_opens_only_with_the_same_key_and_label() {
        let key = testing::master_key().unwrap();
        let locked = key
            .lock("1 https://crm.example.com", "fake-secret")
            .unwrap();

        let open = |key: &MasterKey, label| key.unlock(label, &locked);
        assert_eq!(
            open(&key, "1 https://crm.example.com").as_deref(),
            Some("fake-secret")
        );
        assert_eq!(open(&key, "2 https://crm.example.com"), None);
        let other = MasterKey::new(&"ab".repeat(32)).unwrap().unwrap();
        assert_eq!(open(&other, "1 https://crm.example.com"), None);

        assert!(!String::from_utf8_lossy(&locked).contains("fake-secret"));
        assert_ne!(key.lock("x", "same"), key.lock("x", "same"));
        let mut changed = locked.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert_eq!(key.unlock("1 https://crm.example.com", &changed), None);
        assert_eq!(key.unlock("x", b"short"), None);
    }

    #[test]
    fn a_wrong_master_key_is_refused_without_showing_it() {
        assert!(MasterKey::new("  ").unwrap().is_none());
        for wrong in ["fake-short", &"x".repeat(64), &"अ".repeat(32)] {
            let error = MasterKey::new(wrong).err().unwrap();
            assert!(!error.contains(wrong));
        }
    }
}
