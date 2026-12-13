//! Versioned authenticated encryption for the persistent Cookie Jar.
//!
//! The key lives only in the OS credential store. SQLite stores an opaque
//! envelope so backups and ordinary database reads do not expose Cookie
//! values.

#[cfg(any(test, debug_assertions))]
use std::sync::{Arc, Mutex};

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
#[cfg(all(debug_assertions, not(test)))]
use sha2::{Digest, Sha256};
use thiserror::Error;
use zeroize::Zeroizing;

const ENVELOPE_PREFIX: &str = "rustman-cookies:v1:";
const CREDENTIAL_SERVICE: &str = "org.rustman.cookie-jar";
const ACTIVE_ACCOUNT: &str = "active";
const ALGORITHM: &str = "A256GCM";
const MAX_PLAINTEXT_BYTES: usize = 4 * 1024 * 1024;
const MAX_ENVELOPE_BYTES: usize = 6 * 1024 * 1024;

#[derive(Clone, Debug, Error)]
pub(crate) enum CookieVaultError {
    #[error("Rustman could not access the operating system’s cookie encryption key")]
    CredentialStoreUnavailable,
    #[error("The saved cookie encryption key is missing")]
    MissingKey,
    #[error("The saved cookie encryption key is invalid")]
    InvalidKey,
    #[error("Rustman could not generate a cookie encryption key")]
    RandomnessUnavailable,
    #[error("The encrypted cookie jar is too large")]
    TooLarge,
    #[error("The encrypted cookie jar is damaged or was encrypted with a different key")]
    AuthenticationFailed,
    #[error("The encrypted cookie jar uses an unsupported format")]
    UnsupportedFormat,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    v: u8,
    alg: String,
    kid: String,
    nonce: String,
    ciphertext: String,
}

#[cfg(any(test, debug_assertions))]
type MemoryEntries = Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>;

#[cfg(debug_assertions)]
static PROCESS_TEST_ENTRIES: std::sync::OnceLock<MemoryEntries> = std::sync::OnceLock::new();

#[derive(Clone)]
pub(crate) struct CookieVault {
    #[cfg(any(test, debug_assertions))]
    memory: Option<MemoryEntries>,
}

#[cfg(test)]
impl Default for CookieVault {
    fn default() -> Self {
        Self::in_memory()
    }
}

#[cfg(not(test))]
impl Default for CookieVault {
    fn default() -> Self {
        #[cfg(debug_assertions)]
        {
            match std::env::var("RUSTMAN_TEST_COOKIE_KEY") {
                Ok(value) => {
                    let key = Sha256::digest(value.as_bytes());
                    let entries = MemoryEntries::default();
                    {
                        let mut entries = entries
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        entries.insert("test".to_owned(), key.to_vec());
                        entries.insert(ACTIVE_ACCOUNT.to_owned(), b"test".to_vec());
                    }
                    Self {
                        memory: Some(entries),
                    }
                }
                Err(_) => Self { memory: None },
            }
        }
        #[cfg(not(any(test, debug_assertions)))]
        Self {}
    }
}

impl CookieVault {
    #[cfg(test)]
    pub(crate) fn in_memory() -> Self {
        Self {
            memory: Some(MemoryEntries::default()),
        }
    }

    /// Integration tests reopen services in one process and therefore need
    /// the same deterministic key across those instances.
    #[cfg(debug_assertions)]
    pub(crate) fn process_in_memory() -> Self {
        let memory = PROCESS_TEST_ENTRIES.get_or_init(|| {
            let entries = MemoryEntries::default();
            let kid = "integration-test";
            {
                let mut entries = entries
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                entries.insert(kid.to_owned(), vec![7; 32]);
                entries.insert(ACTIVE_ACCOUNT.to_owned(), kid.as_bytes().to_vec());
            }
            entries
        });
        Self {
            memory: Some(memory.clone()),
        }
    }

    pub(crate) async fn encrypt(&self, plaintext: &str) -> Result<String, CookieVaultError> {
        let vault = self.clone();
        let plaintext = plaintext.to_owned();
        task(move || vault.encrypt_blocking(&plaintext)).await
    }

    pub(crate) fn encrypt_blocking(&self, plaintext: &str) -> Result<String, CookieVaultError> {
        if plaintext.len() > MAX_PLAINTEXT_BYTES {
            return Err(CookieVaultError::TooLarge);
        }
        let (kid, key) = self.active_key_blocking()?;
        let mut nonce = [0; 12];
        getrandom::fill(&mut nonce).map_err(|_| CookieVaultError::RandomnessUnavailable)?;
        let cipher =
            Aes256Gcm::new_from_slice(key.as_slice()).map_err(|_| CookieVaultError::InvalidKey)?;
        let ciphertext = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext.as_bytes(),
                    aad: aad(&kid).as_bytes(),
                },
            )
            .map_err(|_| CookieVaultError::AuthenticationFailed)?;
        let envelope = Envelope {
            v: 1,
            alg: ALGORITHM.to_owned(),
            kid,
            nonce: URL_SAFE_NO_PAD.encode(nonce),
            ciphertext: URL_SAFE_NO_PAD.encode(ciphertext),
        };
        let json =
            serde_json::to_string(&envelope).map_err(|_| CookieVaultError::UnsupportedFormat)?;
        let value = format!("{ENVELOPE_PREFIX}{json}");
        if value.len() > MAX_ENVELOPE_BYTES {
            return Err(CookieVaultError::TooLarge);
        }
        Ok(value)
    }

    pub(crate) fn decrypt_blocking(&self, value: &str) -> Result<String, CookieVaultError> {
        if value.len() > MAX_ENVELOPE_BYTES {
            return Err(CookieVaultError::TooLarge);
        }
        let json = value
            .strip_prefix(ENVELOPE_PREFIX)
            .ok_or(CookieVaultError::UnsupportedFormat)?;
        let envelope: Envelope =
            serde_json::from_str(json).map_err(|_| CookieVaultError::UnsupportedFormat)?;
        if envelope.v != 1 || envelope.alg != ALGORITHM || envelope.kid.is_empty() {
            return Err(CookieVaultError::UnsupportedFormat);
        }
        let nonce = URL_SAFE_NO_PAD
            .decode(envelope.nonce)
            .map_err(|_| CookieVaultError::UnsupportedFormat)?;
        let nonce: [u8; 12] = nonce
            .try_into()
            .map_err(|_| CookieVaultError::UnsupportedFormat)?;
        let ciphertext = URL_SAFE_NO_PAD
            .decode(envelope.ciphertext)
            .map_err(|_| CookieVaultError::UnsupportedFormat)?;
        if ciphertext.len() > MAX_PLAINTEXT_BYTES + 16 {
            return Err(CookieVaultError::TooLarge);
        }
        let key = self.key_blocking(&envelope.kid)?;
        let cipher =
            Aes256Gcm::new_from_slice(key.as_slice()).map_err(|_| CookieVaultError::InvalidKey)?;
        let plaintext = cipher
            .decrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &ciphertext,
                    aad: aad(&envelope.kid).as_bytes(),
                },
            )
            .map_err(|_| CookieVaultError::AuthenticationFailed)?;
        if plaintext.len() > MAX_PLAINTEXT_BYTES {
            return Err(CookieVaultError::TooLarge);
        }
        String::from_utf8(plaintext).map_err(|_| CookieVaultError::UnsupportedFormat)
    }

    fn active_key_blocking(&self) -> Result<(String, Zeroizing<Vec<u8>>), CookieVaultError> {
        if let Some(kid) = self.get_blocking(ACTIVE_ACCOUNT)? {
            let kid = String::from_utf8(kid).map_err(|_| CookieVaultError::InvalidKey)?;
            if kid.is_empty() {
                return Err(CookieVaultError::InvalidKey);
            }
            let key = self.key_blocking(&kid)?;
            return Ok((kid, key));
        }

        let kid = uuid::Uuid::new_v4().to_string();
        let mut bytes = Zeroizing::new([0; 32]);
        getrandom::fill(bytes.as_mut()).map_err(|_| CookieVaultError::RandomnessUnavailable)?;
        self.set_blocking(&kid, bytes.to_vec())?;
        if let Err(error) = self.set_blocking(ACTIVE_ACCOUNT, kid.as_bytes().to_vec()) {
            let _ = self.remove_blocking(&kid);
            return Err(error);
        }
        let key = Zeroizing::new(bytes.to_vec());
        Ok((kid, key))
    }

    fn key_blocking(&self, kid: &str) -> Result<Zeroizing<Vec<u8>>, CookieVaultError> {
        let key = self
            .get_blocking(kid)?
            .ok_or(CookieVaultError::MissingKey)?;
        if key.len() != 32 {
            return Err(CookieVaultError::InvalidKey);
        }
        Ok(Zeroizing::new(key))
    }

    fn get_blocking(&self, account: &str) -> Result<Option<Vec<u8>>, CookieVaultError> {
        #[cfg(any(test, debug_assertions))]
        if let Some(entries) = &self.memory {
            return Ok(entries
                .lock()
                .map_err(|_| CookieVaultError::CredentialStoreUnavailable)?
                .get(account)
                .cloned());
        }
        match entry(account)?.get_secret() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(CookieVaultError::CredentialStoreUnavailable),
        }
    }

    fn set_blocking(&self, account: &str, secret: Vec<u8>) -> Result<(), CookieVaultError> {
        #[cfg(any(test, debug_assertions))]
        if let Some(entries) = &self.memory {
            entries
                .lock()
                .map_err(|_| CookieVaultError::CredentialStoreUnavailable)?
                .insert(account.to_owned(), secret);
            return Ok(());
        }
        entry(account)?
            .set_secret(&secret)
            .map_err(|_| CookieVaultError::CredentialStoreUnavailable)
    }

    fn remove_blocking(&self, account: &str) -> Result<(), CookieVaultError> {
        #[cfg(any(test, debug_assertions))]
        if let Some(entries) = &self.memory {
            entries
                .lock()
                .map_err(|_| CookieVaultError::CredentialStoreUnavailable)?
                .remove(account);
            return Ok(());
        }
        match entry(account)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(CookieVaultError::CredentialStoreUnavailable),
        }
    }
}

fn aad(kid: &str) -> String {
    format!("org.rustman.cookie-jar/v1\0{kid}\0{ALGORITHM}")
}

fn entry(account: &str) -> Result<keyring::Entry, CookieVaultError> {
    if !cfg!(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux"
    )) {
        return Err(CookieVaultError::CredentialStoreUnavailable);
    }
    keyring::Entry::new(CREDENTIAL_SERVICE, account)
        .map_err(|_| CookieVaultError::CredentialStoreUnavailable)
}

async fn task<T: Send + 'static>(
    action: impl FnOnce() -> Result<T, CookieVaultError> + Send + 'static,
) -> Result<T, CookieVaultError> {
    tokio::task::spawn_blocking(action)
        .await
        .map_err(|_| CookieVaultError::CredentialStoreUnavailable)?
}

#[cfg(test)]
mod tests {
    use super::*;

    const JAR: &str = r#"[{"domain":"api.example","name":"session","value":"private-cookie"}]"#;

    #[tokio::test]
    async fn envelope_round_trip_hides_the_plaintext() {
        let vault = CookieVault::in_memory();
        let envelope = vault.encrypt(JAR).await.unwrap();
        assert!(envelope.starts_with(ENVELOPE_PREFIX));
        assert!(!envelope.contains("private-cookie"));
        assert_eq!(vault.decrypt_blocking(&envelope).unwrap(), JAR);
    }

    #[tokio::test]
    async fn a_fresh_nonce_is_used_each_time() {
        let vault = CookieVault::in_memory();
        let first = vault.encrypt(JAR).await.unwrap();
        let second = vault.encrypt(JAR).await.unwrap();
        assert_ne!(first, second);
        assert_eq!(vault.decrypt_blocking(&first).unwrap(), JAR);
        assert_eq!(vault.decrypt_blocking(&second).unwrap(), JAR);
    }

    #[tokio::test]
    async fn tampering_and_missing_keys_fail_closed() {
        let vault = CookieVault::in_memory();
        let envelope = vault.encrypt(JAR).await.unwrap();
        let mut envelope_value: Envelope =
            serde_json::from_str(envelope.strip_prefix(ENVELOPE_PREFIX).unwrap()).unwrap();
        let kid = envelope_value.kid.clone();
        let last = envelope_value.ciphertext.pop().unwrap();
        envelope_value
            .ciphertext
            .push(if last == 'A' { 'B' } else { 'A' });
        let damaged = format!(
            "{ENVELOPE_PREFIX}{}",
            serde_json::to_string(&envelope_value).unwrap()
        );
        assert!(matches!(
            vault.decrypt_blocking(&damaged),
            Err(CookieVaultError::AuthenticationFailed)
        ));

        let entries = vault.memory.as_ref().unwrap();
        entries.lock().unwrap().remove(&kid);
        assert!(matches!(
            vault.decrypt_blocking(&envelope),
            Err(CookieVaultError::MissingKey)
        ));
    }

    #[tokio::test]
    async fn malformed_and_oversized_envelopes_are_rejected() {
        let vault = CookieVault::in_memory();
        assert!(matches!(
            vault.decrypt_blocking("not-an-envelope"),
            Err(CookieVaultError::UnsupportedFormat)
        ));
        assert!(matches!(
            vault.encrypt(&"x".repeat(MAX_PLAINTEXT_BYTES + 1)).await,
            Err(CookieVaultError::TooLarge)
        ));
    }

    #[test]
    #[ignore = "requires an unlocked native OS credential store"]
    fn native_credential_store_round_trip() {
        let account = format!("test-{}", uuid::Uuid::new_v4());
        let entry = entry(&account).unwrap();
        entry.set_secret(b"native-store-probe").unwrap();
        assert_eq!(entry.get_secret().unwrap(), b"native-store-probe");
        entry.delete_credential().unwrap();
    }
}
