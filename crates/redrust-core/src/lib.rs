//! Validated tasks and their lifecycle. This crate does not execute tasks.

use std::fmt;

pub const MAX_ID_BYTES: usize = 64;
pub const MAX_VALUES: usize = 1_000;
pub const MAX_ABS_VALUE: i64 = 1_000_000;
pub const MAX_DELAY_MS: u64 = 60_000;
pub const MAX_ATTEMPTS: u8 = 10;

#[derive(Debug, PartialEq, Eq)]
pub enum TaskKind {
    Sum { values: Vec<i64> },
    Delay { milliseconds: u64 },
}

impl TaskKind {
    fn validate(&self) -> Result<(), TaskError> {
        match self {
            Self::Sum { values } => {
                if !(1..=MAX_VALUES).contains(&values.len()) {
                    return Err(TaskError::InvalidValueCount(values.len()));
                }
                for &value in values {
                    if !(-MAX_ABS_VALUE..=MAX_ABS_VALUE).contains(&value) {
                        return Err(TaskError::ValueOutOfRange(value));
                    }
                }
            }
            Self::Delay { milliseconds } => {
                if !(1..=MAX_DELAY_MS).contains(milliseconds) {
                    return Err(TaskError::InvalidDelay(*milliseconds));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
}

#[derive(Debug)]
pub struct Task {
    id: String,
    kind: TaskKind,
    status: TaskStatus,
    attempts: u8,
    max_attempts: u8,
}

impl Task {
    pub fn new(id: String, kind: TaskKind, max_attempts: u8) -> Result<Self, TaskError> {
        if id.len() > MAX_ID_BYTES || id.trim().is_empty() {
            return Err(TaskError::InvalidId);
        }
        if !(1..=MAX_ATTEMPTS).contains(&max_attempts) {
            return Err(TaskError::InvalidMaxAttempts(max_attempts));
        }
        kind.validate()?;
        Ok(Self {
            id,
            kind,
            status: TaskStatus::Pending,
            attempts: 0,
            max_attempts,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn kind(&self) -> &TaskKind {
        &self.kind
    }

    pub fn status(&self) -> TaskStatus {
        self.status
    }

    pub fn attempts(&self) -> u8 {
        self.attempts
    }

    pub fn max_attempts(&self) -> u8 {
        self.max_attempts
    }

    /// Starting consumes one attempt. Rejected transitions leave the task unchanged.
    pub fn transition_to(&mut self, to: TaskStatus) -> Result<(), TaskError> {
        use TaskStatus::*;

        match (self.status, to) {
            (Pending, Running) => self.attempts += 1,
            (Running, Succeeded | Failed) => {}
            (Failed, Pending) => {
                if self.attempts >= self.max_attempts {
                    return Err(TaskError::AttemptsExhausted);
                }
            }
            (from, to) => return Err(TaskError::InvalidTransition { from, to }),
        }
        self.status = to;
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum TaskError {
    InvalidId,
    InvalidValueCount(usize),
    ValueOutOfRange(i64),
    InvalidDelay(u64),
    InvalidMaxAttempts(u8),
    InvalidTransition { from: TaskStatus, to: TaskStatus },
    AttemptsExhausted,
}

impl fmt::Display for TaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId => write!(
                f,
                "task ID must be nonblank and at most {MAX_ID_BYTES} bytes"
            ),
            Self::InvalidValueCount(n) => write!(f, "sum needs 1..={MAX_VALUES} values, got {n}"),
            Self::ValueOutOfRange(n) => write!(
                f,
                "sum value {n} is outside -{MAX_ABS_VALUE}..={MAX_ABS_VALUE}"
            ),
            Self::InvalidDelay(ms) => write!(f, "delay must be 1..={MAX_DELAY_MS} ms, got {ms}"),
            Self::InvalidMaxAttempts(n) => {
                write!(f, "maximum attempts must be 1..={MAX_ATTEMPTS}, got {n}")
            }
            Self::InvalidTransition { from, to } => {
                write!(f, "cannot transition from {from:?} to {to:?}")
            }
            Self::AttemptsExhausted => write!(f, "no attempts remaining for retry"),
        }
    }
}

impl std::error::Error for TaskError {}

#[cfg(test)]
mod tests;
