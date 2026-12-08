//! Secrets kept in the database (a workspace's own AI key), encrypted.
//!
//! XChaCha20-Poly1305 with a key derived from the server's secret
//! (`DOCTREE_SECRET_KEY`, else `DOCTREE_JWT_SECRET`). Each value is bound to
//! what it belongs to (the `context`, e.g. the workspace id): a value copied
//! to another row does not open. Without a fixed secret the key is random,
//! and what was saved cannot be read after a restart.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use sha2::{Digest, Sha256};

const NONCE: usize = 24;

pub struct Vault {
    cipher: XChaCha20Poly1305,
}

impl Vault {
    pub fn from_secret(secret: &[u8]) -> Self {
        let mut h = Sha256::new();
        h.update(b"doctree:vault:v1\0");
        h.update(secret);
        let key = h.finalize();
        Self {
            cipher: XChaCha20Poly1305::new_from_slice(&key).expect("a 32-byte key"),
        }
    }

    pub fn random() -> Self {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).expect("the OS random source failed");
        Self::from_secret(&secret)
    }

    /// The nonce, then the ciphertext.
    pub fn seal(&self, context: &[u8], plain: &str) -> Vec<u8> {
        let mut nonce = [0u8; NONCE];
        getrandom::fill(&mut nonce).expect("the OS random source failed");
        let sealed = self
            .cipher
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: plain.as_bytes(),
                    aad: context,
                },
            )
            .expect("encryption does not fail");
        [nonce.as_slice(), &sealed].concat()
    }

    /// `None` if it was sealed with another key, for another context, or changed.
    pub fn open(&self, context: &[u8], sealed: &[u8]) -> Option<String> {
        if sealed.len() < NONCE {
            return None;
        }
        let (nonce, body) = sealed.split_at(NONCE);
        let nonce: [u8; NONCE] = nonce.try_into().ok()?;
        let plain = self
            .cipher
            .decrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: body,
                    aad: context,
                },
            )
            .ok()?;
        String::from_utf8(plain).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_only_with_the_same_secret_and_context() {
        let v = Vault::from_secret(b"s1");
        let sealed = v.seal(b"ws-1", "sk-secret");
        assert!(!sealed.windows(9).any(|w| w == b"sk-secret"));
        assert_eq!(v.open(b"ws-1", &sealed).as_deref(), Some("sk-secret"));
        assert_eq!(v.open(b"ws-2", &sealed), None);
        assert_eq!(Vault::from_secret(b"s2").open(b"ws-1", &sealed), None);
        let mut changed = sealed.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert_eq!(v.open(b"ws-1", &changed), None);
        assert_ne!(
            v.seal(b"ws-1", "sk-secret"),
            sealed,
            "a fresh nonce each time"
        );
    }
}
