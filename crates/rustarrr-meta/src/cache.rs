use std::collections::HashMap;
use std::sync::RwLock;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rustarrr_domain::ExtensionError;
use rustarrr_store::{MetadataCacheEntry, Store};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedValue {
    pub payload: String,
    pub cached_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

impl CachedValue {
    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at <= now
    }
}

#[async_trait]
pub trait MetadataCache: Send + Sync {
    async fn get(&self, namespace: &str, key: &str) -> Result<Option<CachedValue>, ExtensionError>;

    async fn put(
        &self,
        namespace: &str,
        key: &str,
        value: CachedValue,
    ) -> Result<(), ExtensionError>;

    async fn delete(&self, namespace: &str, key: &str) -> Result<(), ExtensionError>;

    async fn purge_expired(&self, now: DateTime<Utc>) -> Result<u64, ExtensionError>;
}

#[derive(Debug, Default)]
pub struct InMemoryMetadataCache {
    entries: RwLock<HashMap<(String, String), CachedValue>>,
}

impl InMemoryMetadataCache {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl MetadataCache for InMemoryMetadataCache {
    async fn get(&self, namespace: &str, key: &str) -> Result<Option<CachedValue>, ExtensionError> {
        let guard = self.entries.read().map_err(|_| ExtensionError::Internal {
            message: "in-memory metadata cache lock poisoned".to_owned(),
        })?;
        Ok(guard.get(&(namespace.to_owned(), key.to_owned())).cloned())
    }

    async fn put(
        &self,
        namespace: &str,
        key: &str,
        value: CachedValue,
    ) -> Result<(), ExtensionError> {
        let mut guard = self.entries.write().map_err(|_| ExtensionError::Internal {
            message: "in-memory metadata cache lock poisoned".to_owned(),
        })?;
        guard.insert((namespace.to_owned(), key.to_owned()), value);
        Ok(())
    }

    async fn delete(&self, namespace: &str, key: &str) -> Result<(), ExtensionError> {
        let mut guard = self.entries.write().map_err(|_| ExtensionError::Internal {
            message: "in-memory metadata cache lock poisoned".to_owned(),
        })?;
        guard.remove(&(namespace.to_owned(), key.to_owned()));
        Ok(())
    }

    async fn purge_expired(&self, now: DateTime<Utc>) -> Result<u64, ExtensionError> {
        let mut guard = self.entries.write().map_err(|_| ExtensionError::Internal {
            message: "in-memory metadata cache lock poisoned".to_owned(),
        })?;
        let before = guard.len();
        guard.retain(|_, v| !v.is_expired(now));
        Ok((before - guard.len()) as u64)
    }
}

#[derive(Clone)]
pub struct SurrealMetadataCache {
    store: Store,
}

impl std::fmt::Debug for SurrealMetadataCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SurrealMetadataCache")
            .finish_non_exhaustive()
    }
}

impl SurrealMetadataCache {
    pub fn new(store: Store) -> Self {
        Self { store }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }
}

#[async_trait]
impl MetadataCache for SurrealMetadataCache {
    async fn get(&self, namespace: &str, key: &str) -> Result<Option<CachedValue>, ExtensionError> {
        let entry = self
            .store
            .get_metadata_cache(namespace, key)
            .await
            .map_err(|err| ExtensionError::Internal {
                message: format!("metadata cache read failed: {err}"),
            })?;
        Ok(entry.map(|e| CachedValue {
            payload: e.payload,
            cached_at: e.cached_at,
            expires_at: e.expires_at,
        }))
    }

    async fn put(
        &self,
        namespace: &str,
        key: &str,
        value: CachedValue,
    ) -> Result<(), ExtensionError> {
        let entry = MetadataCacheEntry {
            namespace: namespace.to_owned(),
            cache_key: key.to_owned(),
            payload: value.payload,
            cached_at: value.cached_at,
            expires_at: value.expires_at,
        };
        self.store
            .put_metadata_cache(&entry)
            .await
            .map_err(|err| ExtensionError::Internal {
                message: format!("metadata cache write failed: {err}"),
            })
    }

    async fn delete(&self, namespace: &str, key: &str) -> Result<(), ExtensionError> {
        self.store
            .delete_metadata_cache(namespace, key)
            .await
            .map_err(|err| ExtensionError::Internal {
                message: format!("metadata cache delete failed: {err}"),
            })
    }

    async fn purge_expired(&self, now: DateTime<Utc>) -> Result<u64, ExtensionError> {
        self.store
            .purge_expired_metadata_cache(now)
            .await
            .map_err(|err| ExtensionError::Internal {
                message: format!("metadata cache purge failed: {err}"),
            })
    }
}
