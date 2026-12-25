mod persistent;
use super::{CAPACITY, Entry};
use persistent::RedisStore;
use redrust_protocol::{Claim, Completion, TaskView};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
};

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

#[derive(Default)]
pub(super) struct Memory {
    tasks: BTreeMap<String, Entry>,
    pending: VecDeque<String>,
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

    pub async fn claim(&self, worker: &str) -> Result<Option<Claim>> {
        match self {
            Self::Redis(db) => db.claim(worker).await,
            Self::Memory(lock) => {
                let mut store = lock.lock().unwrap();
                let Some(id) = store.pending.front().cloned() else {
                    return Ok(None);
                };
                let claim = store
                    .tasks
                    .get_mut(&id)
                    .ok_or(Unavailable)?
                    .assign(worker)?;
                store.pending.pop_front();
                Ok(Some(claim))
            }
        }
    }

    pub async fn complete(&self, id: &str, report: Completion) -> Result<TaskView> {
        match self {
            Self::Redis(db) => db.complete(id, report).await,
            Self::Memory(lock) => lock
                .lock()
                .unwrap()
                .tasks
                .get_mut(id)
                .ok_or(Missing)?
                .finish(report),
        }
    }
}
