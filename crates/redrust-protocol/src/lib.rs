//! JSON types shared by the coordinator and network workers.
use redrust_core::{TaskKind, TaskStatus};
use serde::{Deserialize, Serialize};

pub mod worker_config;

#[derive(Debug, Serialize, Deserialize)]
pub struct WorkerPresence {
    pub worker_id: String,
    pub last_seen_ms: u64,
    pub recently_seen: bool,
}

pub const MAX_TIMEOUT_MS: u64 = 60_000;

pub fn valid_worker(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Payload {
    Sum { values: Vec<i64> },
    Delay { milliseconds: u64 },
}

impl From<Payload> for TaskKind {
    fn from(payload: Payload) -> Self {
        match payload {
            Payload::Sum { values } => Self::Sum { values },
            Payload::Delay { milliseconds } => Self::Delay { milliseconds },
        }
    }
}

impl From<&TaskKind> for Payload {
    fn from(kind: &TaskKind) -> Self {
        match kind {
            TaskKind::Sum { values } => Self::Sum {
                values: values.clone(),
            },
            TaskKind::Delay { milliseconds } => Self::Delay {
                milliseconds: *milliseconds,
            },
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Submit {
    pub payload: Payload,
    pub timeout_ms: u64,
    pub max_attempts: u8,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimRequest {
    pub worker_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Claim {
    pub id: String,
    pub payload: Payload,
    pub timeout_ms: u64,
    pub claim_token: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    TimedOut,
    SumOverflow,
    LeaseExpired,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Sum { total: i64 },
    Delay { milliseconds: u64 },
    Failed { reason: Failure },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Completion {
    pub worker_id: String,
    pub claim_token: String,
    pub outcome: Outcome,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Status {
    Pending,
    Running,
    Succeeded,
    Failed,
}

impl From<TaskStatus> for Status {
    fn from(status: TaskStatus) -> Self {
        match status {
            TaskStatus::Pending => Self::Pending,
            TaskStatus::Running => Self::Running,
            TaskStatus::Succeeded => Self::Succeeded,
            TaskStatus::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TaskView {
    pub id: String,
    pub status: Status,
    pub attempts: u8,
    pub max_attempts: u8,
    pub timeout_ms: u64,
    pub worker_id: Option<String>,
    pub result: Option<Outcome>,
    pub lease_expires_at_ms: Option<u64>,
    pub retry_at_ms: Option<u64>,
    pub last_failure: Option<Failure>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Health {
    pub ready: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
}
