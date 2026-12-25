//! Local execution of one validated REDRUST task at a time per call.

use redrust_core::{Task, TaskError, TaskKind, TaskStatus};
use std::{fmt, time::Duration};
use tokio::time::{sleep, timeout};

#[derive(Debug, PartialEq, Eq)]
pub enum ExecutionOutput {
    Sum(i64),
    Delay { milliseconds: u64 },
}

#[derive(Debug, PartialEq, Eq)]
pub enum ExecutionError {
    ZeroTimeout,
    Transition(TaskError),
    SumOverflow,
    TimedOut(Duration),
}

impl fmt::Display for ExecutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroTimeout => write!(f, "execution timeout must be positive"),
            Self::Transition(error) => error.fmt(f),
            Self::SumOverflow => write!(f, "sum exceeds the i64 range"),
            Self::TimedOut(limit) => write!(f, "execution timed out after {limit:?}"),
        }
    }
}

impl std::error::Error for ExecutionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transition(error) => Some(error),
            _ => None,
        }
    }
}

/// Run one pending attempt on a Tokio runtime with time enabled.
///
/// A timeout marks the task failed. Dropping this future after the start
/// can leave the task running; recovery belongs to a future coordinator.
pub async fn execute(task: &mut Task, limit: Duration) -> Result<ExecutionOutput, ExecutionError> {
    if limit.is_zero() {
        return Err(ExecutionError::ZeroTimeout);
    }
    task.transition_to(TaskStatus::Running)
        .map_err(ExecutionError::Transition)?;

    let result = match timeout(limit, run(task.kind())).await {
        Ok(result) => result,
        Err(_) => Err(ExecutionError::TimedOut(limit)),
    };
    let status = if result.is_ok() {
        TaskStatus::Succeeded
    } else {
        TaskStatus::Failed
    };
    task.transition_to(status)
        .map_err(ExecutionError::Transition)?;
    result
}

async fn run(kind: &TaskKind) -> Result<ExecutionOutput, ExecutionError> {
    match kind {
        TaskKind::Sum { values } => {
            let mut total = 0_i64;
            for &value in values {
                total = total
                    .checked_add(value)
                    .ok_or(ExecutionError::SumOverflow)?;
            }
            Ok(ExecutionOutput::Sum(total))
        }
        TaskKind::Delay { milliseconds } => {
            sleep(Duration::from_millis(*milliseconds)).await;
            Ok(ExecutionOutput::Delay {
                milliseconds: *milliseconds,
            })
        }
    }
}
