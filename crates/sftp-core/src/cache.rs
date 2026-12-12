//! Korte cache voor bestandsinfo en mapinhoud.
//!
//! De Verkenner vraagt dezelfde gegevens heel vaak op (iconen, kolommen,
//! miniaturen). Zonder cache wordt elke klik een reeks SFTP-rondes. De cache
//! is bewust kort (enkele seconden): wijzigingen op de Mac zelf zie je dan
//! snel genoeg, en eigen wijzigingen maken de cache direct ongeldig.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

use crate::{Client, Entry, OpenMode, RemoteFile, Result};

#[derive(Debug, Clone, Copy)]
pub struct CacheConfig {
    pub ttl: Duration,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            ttl: Duration::from_secs(5),
        }
    }
}

struct Timed<T> {
    at: Instant,
    value: T,
}

#[derive(Default)]
struct State {
    stats: HashMap<String, Timed<Option<Entry>>>,
    dirs: HashMap<String, Timed<Arc<Vec<Entry>>>>,
}

/// `Client` met een korte cache voor `stat` en `list_dir`.
pub struct CachedClient {
    client: Client,
    config: CacheConfig,
    state: Mutex<State>,
}

impl CachedClient {
    pub fn new(client: Client, config: CacheConfig) -> Self {
        Self {
            client,
            config,
            state: Mutex::default(),
        }
    }

    pub fn inner(&self) -> &Client {
        &self.client
    }

    /// Bestandsinfo, of `None` als het pad niet bestaat. Niet-bestaan wordt
    /// ook gecachet: Windows zoekt vaak naar bestanden als `desktop.ini`.
    pub async fn stat(&self, path: &str) -> Result<Option<Entry>> {
        if let Some(hit) = self.fresh_stat(path).await {
            return Ok(hit);
        }
        let value = match self.client.stat(path).await {
            Ok(entry) => Some(entry),
            Err(e) if e.is_not_found() => None,
            Err(e) => return Err(e),
        };
        self.state.lock().await.stats.insert(
            path.to_owned(),
            Timed {
                at: Instant::now(),
                value: value.clone(),
            },
        );
        Ok(value)
    }

    pub async fn list_dir(&self, path: &str) -> Result<Arc<Vec<Entry>>> {
        {
            let state = self.state.lock().await;
            if let Some(t) = state.dirs.get(path)
                && t.at.elapsed() < self.config.ttl
            {
                return Ok(t.value.clone());
            }
        }
        let entries = Arc::new(self.client.list_dir(path).await?);
        let now = Instant::now();
        let mut state = self.state.lock().await;
        // De mapinhoud levert meteen de bestandsinfo van alle kinderen op.
        for entry in entries.iter() {
            state.stats.insert(
                join(path, &entry.name),
                Timed {
                    at: now,
                    value: Some(entry.clone()),
                },
            );
        }
        state.dirs.insert(
            path.to_owned(),
            Timed {
                at: now,
                value: entries.clone(),
            },
        );
        Ok(entries)
    }

    pub async fn open(&self, path: &str, mode: OpenMode) -> Result<RemoteFile> {
        if mode != OpenMode::Read {
            self.invalidate(path).await;
        }
        self.client.open(path, mode).await
    }

    pub async fn create_dir(&self, path: &str) -> Result<()> {
        self.invalidate(path).await;
        self.client.create_dir(path).await
    }

    pub async fn remove_file(&self, path: &str) -> Result<()> {
        self.invalidate(path).await;
        self.client.remove_file(path).await
    }

    pub async fn remove_dir(&self, path: &str) -> Result<()> {
        self.invalidate(path).await;
        self.client.remove_dir(path).await
    }

    pub async fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        self.invalidate(from).await;
        self.invalidate(to).await;
        self.client.rename(from, to, replace).await
    }

    pub async fn set_len(&self, path: &str, len: u64) -> Result<()> {
        self.invalidate(path).await;
        self.client.set_len(path, len).await
    }

    /// Vergeet een pad, alles eronder en de map waarin het staat.
    pub async fn invalidate(&self, path: &str) {
        let prefix = format!("{}/", path.trim_end_matches('/'));
        let parent = parent(path);
        let mut state = self.state.lock().await;
        state
            .stats
            .retain(|k, _| k != path && !k.starts_with(&prefix));
        state
            .dirs
            .retain(|k, _| k != path && k != parent && !k.starts_with(&prefix));
    }

    async fn fresh_stat(&self, path: &str) -> Option<Option<Entry>> {
        let state = self.state.lock().await;
        let t = state.stats.get(path)?;
        (t.at.elapsed() < self.config.ttl).then(|| t.value.clone())
    }
}

fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

fn parent(path: &str) -> &str {
    match path.trim_end_matches('/').rfind('/') {
        Some(0) => "/",
        Some(i) => &path[..i],
        None => ".",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(join("/", "a"), "/a");
        assert_eq!(join("/Users/addy", "a"), "/Users/addy/a");
        assert_eq!(parent("/Users/addy/a"), "/Users/addy");
        assert_eq!(parent("/a"), "/");
        assert_eq!(parent("a"), ".");
    }
}
