//! Validate in Rust, then compare the exact validated bytes inside Redis.
//! Rust computes transitions. Lua anchors relative deadlines at commit time.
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

const UPDATE: &str = include_str!("update.lua");

const DUE: &str = r#"
local t = redis.call('TIME')
local now = t[1]*1000 + math.floor(t[2]/1000)
return redis.call('ZRANGEBYSCORE', KEYS[1], '-inf', now, 'LIMIT', 0, ARGV[1])
"#;

const READY: &str = r#"
redis.call('HLEN', KEYS[1])
redis.call('LLEN', KEYS[2])
redis.call('ZCARD', KEYS[3])
return redis.acl_check_cmd('HSET', KEYS[1], 'id', 'record')
   and redis.acl_check_cmd('RPUSH', KEYS[2], 'id')
   and redis.acl_check_cmd('LPOP', KEYS[2])
   and redis.acl_check_cmd('ZADD', KEYS[3], 1, 'id')
   and redis.acl_check_cmd('ZREM', KEYS[3], 'id')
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

// Replay prior failed attempts, then validate the current lifecycle and deadlines.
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
    let task = Task::new(view.id, payload.into(), view.max_attempts).map_err(|_| Unavailable)?;
    let mut entry = Entry::new(task, view.timeout_ms);
    let prior = view
        .attempts
        .checked_sub(u8::from(view.worker_id.is_some()))
        .ok_or(Unavailable)?;
    if prior > 0 && view.last_failure.is_none() {
        return Err(Unavailable);
    }
    for _ in 0..prior {
        for status in [TaskStatus::Running, TaskStatus::Failed, TaskStatus::Pending] {
            entry.task.transition_to(status).map_err(|_| Unavailable)?;
        }
    }
    entry.last_failure = view.last_failure;
    if let Some(at) = view.retry_at_ms {
        if at == 0 || prior == 0 || view.worker_id.is_some() {
            return Err(Unavailable);
        }
        entry.retry_at_ms = Some(at);
    }
    if let Some(worker) = view.worker_id {
        if !valid_worker(&worker) {
            return Err(Unavailable);
        }
        entry.start(&worker)?;
    }
    if let Some(outcome) = view.result {
        entry.apply(outcome).map_err(|_| Unavailable)?;
        if let Outcome::Failed { reason } = outcome {
            entry.last_failure = Some(reason);
        }
    }
    if entry.task.status() != TaskStatus::Failed
        && (matches!(view.last_failure, Some(Failure::SumOverflow))
            || (prior == 0 && view.last_failure.is_some()))
    {
        return Err(Unavailable);
    }
    match (
        entry.task.status(),
        view.status,
        claim_token,
        view.lease_expires_at_ms,
    ) {
        (TaskStatus::Pending, Status::Pending, None, None)
        | (TaskStatus::Failed, Status::Failed, None, None)
        | (TaskStatus::Succeeded, Status::Succeeded, None, None) => (),
        (TaskStatus::Running, Status::Running, Some(token), Some(at))
            if Uuid::parse_str(&token).is_ok() && at > 0 =>
        {
            entry.token = Some(token);
            entry.lease_expires_at_ms = Some(at);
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
    deadlines: String,
}

impl RedisStore {
    pub fn new(url: &str, namespace: &str) -> std::result::Result<Self, &'static str> {
        let invalid = "expected a loopback redis:// URL in REDRUST_REDIS_URL";
        let mut info = url.into_connection_info().map_err(|_| invalid)?;
        match &mut info.addr {
            ConnectionAddr::Tcp(host, _) if matches!(host.as_str(), "127.0.0.1" | "localhost") => {
                *host = "127.0.0.1".into()
            }
            _ => return Err(invalid),
        }
        Self::with_client(Client::open(info).map_err(|_| invalid)?, namespace)
    }

    pub fn private(namespace: &str) -> std::result::Result<Self, &'static str> {
        Self::with_client(
            Client::open(worker_config::PRIVATE_REDIS)
                .map_err(|_| "invalid internal Redis endpoint")?,
            namespace,
        )
    }

    fn with_client(client: Client, namespace: &str) -> std::result::Result<Self, &'static str> {
        if !valid_worker(namespace) {
            return Err("invalid REDRUST_NAMESPACE");
        }
        Ok(Self {
            client,
            tasks: format!("redrust:{namespace}:tasks"),
            pending: format!("redrust:{namespace}:pending"),
            deadlines: format!("redrust:{namespace}:deadlines"),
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
            .arg(3)
            .arg(&self.tasks)
            .arg(&self.pending)
            .arg(&self.deadlines)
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

    // All callers prepare a candidate using zero as the time origin. Redis
    // returns the committed bytes with absolute deadlines, or nil on a race.
    async fn update(
        &self,
        conn: &mut MultiplexedConnection,
        op: &str,
        raw: &str,
        entry: &Entry,
    ) -> Result<Option<String>> {
        Ok(redis::cmd("EVAL")
            .arg(UPDATE)
            .arg(3)
            .arg(&self.tasks)
            .arg(&self.pending)
            .arg(&self.deadlines)
            .arg(op)
            .arg(entry.task.id())
            .arg(raw)
            .arg(encode(entry)?)
            .query_async(conn)
            .await?)
    }

    pub async fn claim(&self, worker: &str, grace: u64) -> Result<Option<Claim>> {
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
            let claim = entry.assign(worker, 0, grace)?;
            if self
                .update(&mut conn, "claim", &raw, &entry)
                .await?
                .is_some()
            {
                return Ok(Some(claim));
            }
        }
    }

    pub async fn complete(&self, id: &str, report: Completion) -> Result<TaskView> {
        let mut conn = self.connect().await?;
        let raw = self.read(&mut conn, id).await?;
        let mut entry = restore(id, &raw)?;
        entry.finish(report, 0)?;
        let committed = self
            .update(&mut conn, "complete", &raw, &entry)
            .await?
            .ok_or(Conflict)?;
        Ok(restore(id, &committed)?.view())
    }

    pub async fn recover(&self) -> Result<()> {
        let mut conn = self.connect().await?;
        let ids: Vec<String> = redis::cmd("EVAL")
            .arg(DUE)
            .arg(1)
            .arg(&self.deadlines)
            .arg(super::BATCH)
            .query_async(&mut conn)
            .await?;
        for id in ids {
            let raw = self.read(&mut conn, &id).await?;
            let mut entry = restore(&id, &raw)?;
            let op = if entry.retry_at_ms.take().is_some() {
                "promote"
            } else if entry.lease_expires_at_ms.is_some() {
                entry.expire(0)?;
                "expire"
            } else {
                continue;
            };
            self.update(&mut conn, op, &raw, &entry).await?;
        }
        Ok(())
    }
}
