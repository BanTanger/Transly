//! OS credential storage for BYOK provider keys (T24).
//!
//! The key never leaves the OS secret store. The database and the WebView only
//! ever see an opaque [`SecretRef`]; this module is the only code that reads or
//! writes the secret, and it never returns it through `Debug`, a log line or a
//! serialized value.
//!
//! macOS uses the Keychain through `security-framework`. Windows DPAPI is not
//! implemented in this build and answers [`SecretError::Unavailable`]; the
//! Windows package is a separate, unverified target.

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

/// A secret-store failure. It never carries the secret or a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretError {
    /// No backend is available on this platform or the store refused access.
    Unavailable,
    /// The caller supplied an invalid reference.
    InvalidReference,
}

impl fmt::Display for SecretError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => formatter.write_str("secret store unavailable"),
            Self::InvalidReference => formatter.write_str("invalid secret reference"),
        }
    }
}

impl std::error::Error for SecretError {}

/// An opaque reference persisted in `ProviderProfile.api_key_ref`.
///
/// It identifies a secret; it never contains one. The canonical form is
/// `provider/<profile_id>`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SecretRef(String);

impl SecretRef {
    pub fn provider(profile_id: &str) -> Result<Self, SecretError> {
        if profile_id.is_empty() || profile_id.len() > 128 {
            return Err(SecretError::InvalidReference);
        }
        let reference = format!("provider/{profile_id}");
        Ok(Self(reference))
    }

    /// Parse a persisted reference back into its identity.
    pub fn parse(value: &str) -> Result<Self, SecretError> {
        let Some(profile_id) = value.strip_prefix("provider/") else {
            return Err(SecretError::InvalidReference);
        };
        Self::provider(profile_id)
    }

    /// The update-check credential: a read-only GitHub token for the release
    /// feed. It never names a provider and never reaches a model call, so it
    /// keeps its own account name in the same OS store.
    pub fn update_token() -> Self {
        Self("update/github".to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The single seam over an OS credential store.
pub trait SecretStore: Send + Sync {
    fn set(&self, reference: &SecretRef, secret: &str) -> Result<(), SecretError>;
    fn get(&self, reference: &SecretRef) -> Result<Option<String>, SecretError>;
    fn delete(&self, reference: &SecretRef) -> Result<(), SecretError>;
}

/// In-memory store for tests and for a build with no OS backend.
#[derive(Default)]
pub struct MemorySecretStore {
    secrets: Mutex<HashMap<SecretRef, String>>,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<SecretRef, String>> {
        self.secrets
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

impl SecretStore for MemorySecretStore {
    fn set(&self, reference: &SecretRef, secret: &str) -> Result<(), SecretError> {
        self.lock().insert(reference.clone(), secret.to_owned());
        Ok(())
    }

    fn get(&self, reference: &SecretRef) -> Result<Option<String>, SecretError> {
        Ok(self.lock().get(reference).cloned())
    }

    fn delete(&self, reference: &SecretRef) -> Result<(), SecretError> {
        self.lock().remove(reference);
        Ok(())
    }
}

/// The build's default store: the Keychain on macOS, unavailable elsewhere.
pub fn default_store() -> Box<dyn SecretStore> {
    #[cfg(target_os = "macos")]
    {
        Box::new(KeychainSecretStore::new("com.transly.app.provider"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Box::new(UnavailableSecretStore)
    }
}

/// A store that refuses every operation. Used where no OS backend is wired.
#[derive(Clone, Copy, Debug, Default)]
pub struct UnavailableSecretStore;

impl SecretStore for UnavailableSecretStore {
    fn set(&self, _reference: &SecretRef, _secret: &str) -> Result<(), SecretError> {
        Err(SecretError::Unavailable)
    }

    fn get(&self, _reference: &SecretRef) -> Result<Option<String>, SecretError> {
        Err(SecretError::Unavailable)
    }

    fn delete(&self, _reference: &SecretRef) -> Result<(), SecretError> {
        Err(SecretError::Unavailable)
    }
}

#[cfg(target_os = "macos")]
pub use keychain::KeychainSecretStore;

#[cfg(target_os = "macos")]
mod keychain {
    use super::{SecretError, SecretRef, SecretStore};
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };

    /// Keychain-backed store. `service` namespaces the app; `account` is the
    /// [`SecretRef`] string.
    pub struct KeychainSecretStore {
        service: String,
    }

    impl KeychainSecretStore {
        pub fn new(service: impl Into<String>) -> Self {
            Self {
                service: service.into(),
            }
        }
    }

    impl SecretStore for KeychainSecretStore {
        fn set(&self, reference: &SecretRef, secret: &str) -> Result<(), SecretError> {
            set_generic_password(&self.service, reference.as_str(), secret.as_bytes())
                .map_err(|_| SecretError::Unavailable)
        }

        fn get(&self, reference: &SecretRef) -> Result<Option<String>, SecretError> {
            match get_generic_password(&self.service, reference.as_str()) {
                Ok(bytes) => String::from_utf8(bytes)
                    .map(Some)
                    .map_err(|_| SecretError::Unavailable),
                Err(error) => {
                    // The framework reports "not found" as an error; a missing
                    // item is not a failure for the caller.
                    if error.code() == -25300 {
                        Ok(None)
                    } else {
                        Err(SecretError::Unavailable)
                    }
                }
            }
        }

        fn delete(&self, reference: &SecretRef) -> Result<(), SecretError> {
            match delete_generic_password(&self.service, reference.as_str()) {
                Ok(()) => Ok(()),
                Err(error) if error.code() == -25300 => Ok(()),
                Err(_) => Err(SecretError::Unavailable),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_round_trip_and_delete() {
        let store = MemorySecretStore::new();
        let reference = SecretRef::provider("019ba100-0000-7000-8000-000000000001").expect("ref");
        assert_eq!(store.get(&reference).expect("get"), None);
        store.set(&reference, "sk-test-value").expect("set");
        assert_eq!(
            store.get(&reference).expect("get"),
            Some("sk-test-value".to_owned())
        );
        store.delete(&reference).expect("delete");
        assert_eq!(store.get(&reference).expect("get"), None);
    }

    #[test]
    fn reference_rejects_empty_and_round_trips() {
        assert!(SecretRef::provider("").is_err());
        let reference = SecretRef::provider("p1").expect("ref");
        assert_eq!(reference.as_str(), "provider/p1");
        assert_eq!(SecretRef::parse("provider/p1").expect("parse"), reference);
        assert!(SecretRef::parse("p1").is_err());
        assert!(SecretRef::parse("keychain/p1").is_err());
    }

    #[test]
    fn unavailable_store_refuses_every_operation() {
        let store = UnavailableSecretStore;
        let reference = SecretRef::provider("p1").expect("ref");
        assert_eq!(store.set(&reference, "x"), Err(SecretError::Unavailable));
        assert_eq!(store.get(&reference), Err(SecretError::Unavailable));
        assert_eq!(store.delete(&reference), Err(SecretError::Unavailable));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn keychain_round_trip_and_delete() {
        let service = format!("com.transly.app.test.{}", uuid::Uuid::now_v7());
        let store = KeychainSecretStore::new(service);
        let reference = SecretRef::provider("keychain-test").expect("ref");
        let _ = store.delete(&reference);
        assert_eq!(store.get(&reference).expect("get"), None);
        store.set(&reference, "sk-keychain-test").expect("set");
        assert_eq!(
            store.get(&reference).expect("get"),
            Some("sk-keychain-test".to_owned())
        );
        store.delete(&reference).expect("delete");
        assert_eq!(store.get(&reference).expect("get"), None);
    }
}
