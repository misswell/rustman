//! The OS credential store holds OAuth secrets separately from workspace data.

use thiserror::Error;

const SERVICE: &str = "org.rustman.oauth2";

#[derive(Clone, Copy)]
pub(crate) enum Credential {
    ClientSecret,
    RefreshToken,
}

impl Credential {
    fn label(self) -> &'static str {
        match self {
            Self::ClientSecret => "client",
            Self::RefreshToken => "refresh",
        }
    }
}

#[derive(Clone, Copy, Debug, Error)]
pub(crate) enum VaultError {
    #[error("Rustman could not access the operating system’s credential store")]
    Unavailable,
    #[error("The operating system’s credential store contains an invalid OAuth entry")]
    InvalidEntry,
}

#[derive(Clone, Default)]
pub(crate) struct Vault {
    #[cfg(test)]
    memory: Option<TestVault>,
}

#[cfg(test)]
type TestVault = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>;

impl Vault {
    #[cfg(test)]
    pub(crate) fn in_memory() -> Self {
        Self {
            memory: Some(TestVault::default()),
        }
    }

    pub(crate) async fn get(
        &self,
        profile_key: &str,
        kind: Credential,
    ) -> Result<Option<String>, VaultError> {
        let key = entry_key(profile_key, kind);
        #[cfg(test)]
        if let Some(entries) = &self.memory {
            return Ok(entries
                .lock()
                .map_err(|_| VaultError::Unavailable)?
                .get(&key)
                .cloned());
        }
        task(move || match entry(&key)?.get_secret() {
            Ok(bytes) => String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| VaultError::InvalidEntry),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(VaultError::Unavailable),
        })
        .await
    }

    pub(crate) async fn set(
        &self,
        profile_key: &str,
        kind: Credential,
        secret: String,
    ) -> Result<(), VaultError> {
        let key = entry_key(profile_key, kind);
        #[cfg(test)]
        if let Some(entries) = &self.memory {
            entries
                .lock()
                .map_err(|_| VaultError::Unavailable)?
                .insert(key, secret);
            return Ok(());
        }
        task(move || {
            entry(&key)?
                .set_secret(secret.as_bytes())
                .map_err(|_| VaultError::Unavailable)
        })
        .await
    }

    pub(crate) async fn remove(
        &self,
        profile_key: &str,
        kind: Credential,
    ) -> Result<(), VaultError> {
        let key = entry_key(profile_key, kind);
        #[cfg(test)]
        if let Some(entries) = &self.memory {
            entries
                .lock()
                .map_err(|_| VaultError::Unavailable)?
                .remove(&key);
            return Ok(());
        }
        task(move || match entry(&key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(VaultError::Unavailable),
        })
        .await
    }
}

fn entry_key(profile_key: &str, kind: Credential) -> String {
    format!("{profile_key}/{}", kind.label())
}

fn entry(key: &str) -> Result<keyring::Entry, VaultError> {
    // Keyring falls back to its mock backend on unsupported platforms.
    // Report that the vault is missing instead of silently losing credentials.
    if !cfg!(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux"
    )) {
        return Err(VaultError::Unavailable);
    }
    keyring::Entry::new(SERVICE, key).map_err(|_| VaultError::Unavailable)
}

async fn task<T: Send + 'static>(
    action: impl FnOnce() -> Result<T, VaultError> + Send + 'static,
) -> Result<T, VaultError> {
    tokio::task::spawn_blocking(action)
        .await
        .map_err(|_| VaultError::Unavailable)?
}
