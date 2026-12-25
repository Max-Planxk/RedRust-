mod persistent;
#[cfg(test)]
mod tests;
use super::{CAPACITY, Entry};
use persistent::RedisStore;
use redrust_protocol::{Claim, Completion, TaskView};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::time::Instant;
const BATCH: usize = 32;

#[derive(Debug)]
pub(super) enum StoreError {
    Missing,
    Conflict,
    Invalid,
    Full,
    Unavailable,
}
use StoreError::*;
type Result<T> = std::result::Result<T, StoreError>;

pub(super) struct Memory {
    tasks: BTreeMap<String, Entry>,
    pending: VecDeque<String>,
    epoch_ms: u64,
    origin: Instant,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            tasks: BTreeMap::new(),
            pending: VecDeque::new(),
            epoch_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            origin: Instant::now(),
        }
    }
}

impl Memory {
    // Anchor once to Unix time, then use Tokio's monotonic (test-pausable) clock.
    fn now(&self) -> u64 {
        self.epoch_ms + self.origin.elapsed().as_millis() as u64
    }

    fn recover(&mut self) -> Result<()> {
        let now = self.now();
        let mut due: Vec<_> = self
            .tasks
            .iter()
            .filter_map(|(id, e)| {
                let at = e.lease_expires_at_ms.or(e.retry_at_ms)?;
                (at <= now).then(|| (at, id.clone()))
            })
            .collect();
        due.sort_unstable();
        for (_, id) in due.into_iter().take(BATCH) {
            let entry = self.tasks.get_mut(&id).ok_or(Unavailable)?;
            if entry.retry_at_ms.take().is_some() {
                self.pending.push_back(id);
            } else {
                entry.expire(now)?;
            }
        }
        Ok(())
    }
}

pub(super) enum Backend {
    Memory(Mutex<Memory>),
    Redis(RedisStore),
}

impl Default for Backend {
    fn default() -> Self {
        Self::Memory(Mutex::default())
    }
}

impl Backend {
    pub fn redis(url: &str, namespace: &str) -> std::result::Result<Self, &'static str> {
        RedisStore::new(url, namespace).map(Self::Redis)
    }

    pub fn private_redis(namespace: &str) -> std::result::Result<Self, &'static str> {
        RedisStore::private(namespace).map(Self::Redis)
    }

    pub async fn ready(&self) -> Result<()> {
        match self {
            Self::Memory(_) => Ok(()),
            Self::Redis(db) => db.ready().await,
        }
    }

    pub async fn submit(&self, entry: Entry) -> Result<()> {
        match self {
            Self::Redis(db) => db.submit(entry).await,
            Self::Memory(lock) => {
                let mut store = lock.lock().unwrap();
                if store.tasks.len() >= CAPACITY {
                    return Err(Full);
                }
                let id = entry.task.id().to_owned();
                store.pending.push_back(id.clone());
                store.tasks.insert(id, entry);
                Ok(())
            }
        }
    }

    pub async fn list(&self) -> Result<Vec<TaskView>> {
        match self {
            Self::Redis(db) => db.list().await,
            Self::Memory(lock) => Ok(lock
                .lock()
                .unwrap()
                .tasks
                .values()
                .map(Entry::view)
                .collect()),
        }
    }

    pub async fn detail(&self, id: &str) -> Result<TaskView> {
        match self {
            Self::Redis(db) => db.detail(id).await,
            Self::Memory(lock) => Ok(lock.lock().unwrap().tasks.get(id).ok_or(Missing)?.view()),
        }
    }

    pub async fn recover(&self) -> Result<()> {
        match self {
            Self::Redis(db) => db.recover().await,
            Self::Memory(lock) => lock.lock().unwrap().recover(),
        }
    }

    pub async fn claim(&self, worker: &str, grace: u64) -> Result<Option<Claim>> {
        match self {
            Self::Redis(db) => db.claim(worker, grace).await,
            Self::Memory(lock) => {
                let mut store = lock.lock().unwrap();
                let Some(id) = store.pending.front().cloned() else {
                    return Ok(None);
                };
                let now = store.now();
                let claim = store
                    .tasks
                    .get_mut(&id)
                    .ok_or(Unavailable)?
                    .assign(worker, now, grace)?;
                store.pending.pop_front();
                Ok(Some(claim))
            }
        }
    }

    pub async fn complete(&self, id: &str, report: Completion) -> Result<TaskView> {
        match self {
            Self::Redis(db) => db.complete(id, report).await,
            Self::Memory(lock) => {
                let mut store = lock.lock().unwrap();
                let now = store.now();
                let entry = store.tasks.get_mut(id).ok_or(Missing)?;
                entry.finish(report, now)?;
                Ok(entry.view())
            }
        }
    }
}
