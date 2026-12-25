//! Validate in Rust, then compare the exact validated bytes inside Redis.
//! No Lua JSON conversion, duplicate lifecycle rules, or unguarded writes.
use super::{CAPACITY, Entry, Result, StoreError, StoreError::*};
use redis::{
    AsyncCommands, AsyncConnectionConfig, Client, ConnectionAddr, IntoConnectionInfo,
    aio::MultiplexedConnection,
};
use redrust_core::{Task, TaskStatus};
use redrust_protocol::*;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};
use uuid::Uuid;

// Preflight both key types and the second write's permissions. A Lua runtime
// error does not undo earlier writes. The first write itself can fail safely.
const SUBMIT: &str = r#"
local count = redis.call('HLEN', KEYS[1])
local queued = redis.call('LLEN', KEYS[2])
if count >= tonumber(ARGV[1]) then return 0 end
if queued > count or redis.call('HEXISTS', KEYS[1], ARGV[2]) == 1 then return -1 end
if not redis.acl_check_cmd('RPUSH', KEYS[2], ARGV[2]) then return -1 end
redis.call('HSET', KEYS[1], ARGV[2], ARGV[3])
redis.call('RPUSH', KEYS[2], ARGV[2])
return 1
"#;

const HEAD: &str = r#"
local id = redis.call('LINDEX', KEYS[2], 0)
if not id then return nil end
return {id, redis.call('HGET', KEYS[1], id)}
"#;

const CLAIM: &str = r#"
if redis.call('LINDEX', KEYS[2], 0) ~= ARGV[1] then return 0 end
if redis.call('HGET', KEYS[1], ARGV[1]) ~= ARGV[2] then return -1 end
if not redis.acl_check_cmd('LPOP', KEYS[2]) then return -1 end
redis.call('HSET', KEYS[1], ARGV[1], ARGV[3])
redis.call('LPOP', KEYS[2])
return 1
"#;

const COMPLETE: &str = r#"
if redis.call('HGET', KEYS[1], ARGV[1]) ~= ARGV[2] then return 0 end
redis.call('HSET', KEYS[1], ARGV[1], ARGV[3])
return 1
"#;

const READY: &str = r#"
redis.call('HLEN', KEYS[1])
redis.call('LLEN', KEYS[2])
return redis.acl_check_cmd('HSET', KEYS[1], 'id', 'record')
   and redis.acl_check_cmd('RPUSH', KEYS[2], 'id')
   and redis.acl_check_cmd('LPOP', KEYS[2])
"#;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    view: TaskView,
    payload: Payload,
    claim_token: Option<String>,
}

fn encode(entry: &Entry) -> Result<String> {
    serde_json::to_string(&Record {
        view: entry.view(),
        payload: entry.task.kind().into(),
        claim_token: entry.token.clone(),
    })
    .map_err(|_| Unavailable)
}

// Phase 4 permits only one start. Replay legal transitions and cross-check all
// derived state instead of trusting serialized attempts or status.
fn restore(id: &str, raw: &str) -> Result<Entry> {
    let Record {
        view,
        payload,
        claim_token,
    } = serde_json::from_str(raw).map_err(|_| Unavailable)?;
    if view.id != id
        || Uuid::parse_str(id).is_err()
        || !(1..=MAX_TIMEOUT_MS).contains(&view.timeout_ms)
    {
        return Err(Unavailable);
    }
    let mut entry = Entry {
        task: Task::new(view.id, payload.into(), view.max_attempts).map_err(|_| Unavailable)?,
        timeout_ms: view.timeout_ms,
        worker_id: None,
        token: None,
        result: None,
    };
    if let Some(worker) = view.worker_id {
        if !valid_worker(&worker) {
            return Err(Unavailable);
        }
        entry.start(&worker)?;
    }
    if let Some(outcome) = view.result {
        entry.apply(outcome).map_err(|_| Unavailable)?;
    }
    match (entry.task.status(), view.status, claim_token) {
        (TaskStatus::Pending, Status::Pending, None)
        | (TaskStatus::Failed, Status::Failed, None)
        | (TaskStatus::Succeeded, Status::Succeeded, None) => (),
        (TaskStatus::Running, Status::Running, Some(token)) if Uuid::parse_str(&token).is_ok() => {
            entry.token = Some(token)
        }
        _ => return Err(Unavailable),
    }
    if entry.task.attempts() != view.attempts {
        return Err(Unavailable);
    }
    Ok(entry)
}

impl From<redis::RedisError> for StoreError {
    fn from(_: redis::RedisError) -> Self {
        Unavailable
    }
}

pub(crate) struct RedisStore {
    client: Client,
    tasks: String,
    pending: String,
}

impl RedisStore {
    pub fn new(url: &str, namespace: &str) -> std::result::Result<Self, &'static str> {
        if !valid_worker(namespace) {
            return Err("invalid REDRUST_NAMESPACE");
        }
        let invalid = "expected a loopback redis:// URL in REDRUST_REDIS_URL";
        let mut info = url.into_connection_info().map_err(|_| invalid)?;
        match &mut info.addr {
            ConnectionAddr::Tcp(host, _) if matches!(host.as_str(), "127.0.0.1" | "localhost") => {
                *host = "127.0.0.1".into()
            }
            _ => return Err(invalid),
        }
        Ok(Self {
            client: Client::open(info).map_err(|_| invalid)?,
            tasks: format!("redrust:{namespace}:tasks"),
            pending: format!("redrust:{namespace}:pending"),
        })
    }

    async fn connect(&self) -> Result<MultiplexedConnection> {
        let config = AsyncConnectionConfig::new()
            .set_connection_timeout(Duration::from_secs(1))
            .set_response_timeout(Duration::from_secs(2));
        Ok(self
            .client
            .get_multiplexed_async_connection_with_config(&config)
            .await?)
    }

    pub async fn ready(&self) -> Result<()> {
        let mut conn = self.connect().await?;
        let ready: bool = redis::cmd("EVAL")
            .arg(READY)
            .arg(2)
            .arg(&self.tasks)
            .arg(&self.pending)
            .query_async(&mut conn)
            .await?;
        ready.then_some(()).ok_or(Unavailable)
    }

    pub async fn submit(&self, entry: Entry) -> Result<()> {
        let mut conn = self.connect().await?;
        let code: i32 = redis::cmd("EVAL")
            .arg(SUBMIT)
            .arg(2)
            .arg(&self.tasks)
            .arg(&self.pending)
            .arg(CAPACITY)
            .arg(entry.task.id())
            .arg(encode(&entry)?)
            .query_async(&mut conn)
            .await?;
        match code {
            1 => Ok(()),
            0 => Err(Full),
            _ => Err(Unavailable),
        }
    }

    pub async fn list(&self) -> Result<Vec<TaskView>> {
        let records: BTreeMap<String, String> = self.connect().await?.hgetall(&self.tasks).await?;
        records
            .into_iter()
            .map(|(id, raw)| Ok(restore(&id, &raw)?.view()))
            .collect()
    }

    async fn read(&self, conn: &mut MultiplexedConnection, id: &str) -> Result<String> {
        conn.hget::<_, _, Option<String>>(&self.tasks, id)
            .await?
            .ok_or(Missing)
    }

    pub async fn detail(&self, id: &str) -> Result<TaskView> {
        let raw = self.read(&mut self.connect().await?, id).await?;
        Ok(restore(id, &raw)?.view())
    }

    pub async fn claim(&self, worker: &str) -> Result<Option<Claim>> {
        let mut conn = self.connect().await?;
        loop {
            let head: Option<(String, String)> = redis::cmd("EVAL")
                .arg(HEAD)
                .arg(2)
                .arg(&self.tasks)
                .arg(&self.pending)
                .query_async(&mut conn)
                .await?;
            let Some((id, raw)) = head else {
                return Ok(None);
            };
            let mut entry = restore(&id, &raw)?;
            let claim = entry.assign(worker)?;
            let code: i32 = redis::cmd("EVAL")
                .arg(CLAIM)
                .arg(2)
                .arg(&self.tasks)
                .arg(&self.pending)
                .arg(id)
                .arg(raw)
                .arg(encode(&entry)?)
                .query_async(&mut conn)
                .await?;
            match code {
                1 => return Ok(Some(claim)),
                0 => continue, // Another claimant won. No write or attempt occurred here.
                _ => return Err(Unavailable),
            }
        }
    }

    pub async fn complete(&self, id: &str, report: Completion) -> Result<TaskView> {
        let mut conn = self.connect().await?;
        let raw = self.read(&mut conn, id).await?;
        let mut entry = restore(id, &raw)?;
        let view = entry.finish(report)?;
        let changed: bool = redis::cmd("EVAL")
            .arg(COMPLETE)
            .arg(1)
            .arg(&self.tasks)
            .arg(id)
            .arg(raw)
            .arg(encode(&entry)?)
            .query_async(&mut conn)
            .await?;
        if !changed {
            return Err(Conflict);
        }
        Ok(view)
    }
}
