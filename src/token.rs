//! Random cookie values, and hashes of them.

use sha2::{Digest, Sha256};

/// 64 random letters and digits from the operating system, impossible to guess.
/// Like bin2hex(random_bytes(32)) in PHP.
pub fn new_token() -> String {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).expect("the operating system has no random numbers");
    hex(&bytes)
}

/// 12 random letters and digits for a link. Without 0, 1, i, l and o, because people may
/// have to type it from a poster.
pub fn short_code() -> String {
    const LETTERS: &[u8; 31] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut code = String::new();
    while code.len() < 12 {
        let mut byte = [0];
        getrandom::fill(&mut byte).expect("the operating system has no random numbers");
        // 248 is 8 x 31. Without this, the first letters would come more often.
        if byte[0] < 248 {
            code.push(char::from(LETTERS[usize::from(byte[0]) % 31]));
        }
    }
    code
}

/// Like hash('sha256', $text) in PHP.
pub fn hash(text: &str) -> String {
    hex(&Sha256::digest(text))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_long_and_different() {
        assert_eq!(new_token().len(), 64);
        assert_ne!(new_token(), new_token());
    }

    #[test]
    fn short_codes_are_easy_to_type_and_different() {
        let code = short_code();
        assert_eq!(code.len(), 12);
        assert!(!code.contains(['0', '1', 'i', 'l', 'o']));
        assert_ne!(code, short_code());
    }

    #[test]
    fn hash_is_standard_sha256() {
        assert_eq!(
            hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
