pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> anyhow::Result<Option<String>>;
    fn set(&self, key: &str, value: &str) -> anyhow::Result<()>;
    fn delete(&self, key: &str) -> anyhow::Result<()>;
}

pub struct KeyringStore {
    service: String,
}

impl KeyringStore {
    pub fn new() -> Self {
        Self {
            service: "murmel".into(),
        }
    }
}

impl SecretStore for KeyringStore {
    fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
        let entry = keyring::Entry::new(&self.service, key)?;
        let result = match entry.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.into()),
        };
        match &result {
            Ok(Some(v)) => tracing::info!(key, len = v.len(), "keyring get: hit"),
            Ok(None) => tracing::info!(key, "keyring get: miss"),
            Err(e) => tracing::warn!(key, error = %e, "keyring get: error"),
        }
        result
    }
    fn set(&self, key: &str, value: &str) -> anyhow::Result<()> {
        let entry = keyring::Entry::new(&self.service, key)?;
        entry.set_password(value)?;
        tracing::info!(key, len = value.len(), "keyring set: ok");
        Ok(())
    }
    fn delete(&self, key: &str) -> anyhow::Result<()> {
        let entry = keyring::Entry::new(&self.service, key)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => {
                tracing::info!(key, "keyring delete: ok");
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
pub mod fake {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct InMemoryStore {
        inner: Mutex<HashMap<String, String>>,
    }

    impl SecretStore for InMemoryStore {
        fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
            Ok(self.inner.lock().unwrap().get(key).cloned())
        }
        fn set(&self, key: &str, value: &str) -> anyhow::Result<()> {
            self.inner.lock().unwrap().insert(key.into(), value.into());
            Ok(())
        }
        fn delete(&self, key: &str) -> anyhow::Result<()> {
            self.inner.lock().unwrap().remove(key);
            Ok(())
        }
    }
}

pub const KEY_OPENAI: &str = "openai_api_key";
pub const KEY_OPENROUTER: &str = "openrouter_api_key";
pub const KEY_MISTRAL: &str = "mistral_api_key";

#[cfg(test)]
mod tests {
    use super::fake::InMemoryStore;
    use super::*;

    #[test]
    fn round_trip_and_delete() {
        let s = InMemoryStore::default();
        assert!(s.get(KEY_OPENAI).unwrap().is_none());
        s.set(KEY_OPENAI, "sk-x").unwrap();
        assert_eq!(s.get(KEY_OPENAI).unwrap().as_deref(), Some("sk-x"));
        s.delete(KEY_OPENAI).unwrap();
        assert!(s.get(KEY_OPENAI).unwrap().is_none());
    }
}
