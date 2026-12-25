use redrust_core::{Task, TaskError, TaskKind, TaskStatus::*};
use redrust_worker::{ExecutionError, ExecutionOutput, execute};
use std::time::Duration;
use tokio::time::Instant;

const SHORT: Duration = Duration::from_millis(10);
const LONG: Duration = Duration::from_secs(1);

fn delay() -> Task {
    Task::new("wait".into(), TaskKind::Delay { milliseconds: 100 }, 2).unwrap()
}

#[tokio::test(start_paused = true)]
async fn sums_signed_values_once() {
    let kind = TaskKind::Sum {
        values: vec![-5, 8, 2],
    };
    let mut task = Task::new("sum".into(), kind, 1).unwrap();
    assert_eq!(execute(&mut task, LONG).await, Ok(ExecutionOutput::Sum(5)));
    assert_eq!((task.status(), task.attempts()), (Succeeded, 1));
}

#[tokio::test(start_paused = true)]
async fn delay_waits_for_its_duration() {
    let mut task = delay();
    let start = Instant::now();
    assert_eq!(
        execute(&mut task, LONG).await,
        Ok(ExecutionOutput::Delay { milliseconds: 100 })
    );
    assert_eq!(start.elapsed(), Duration::from_millis(100));
    assert_eq!((task.status(), task.attempts()), (Succeeded, 1));
}

#[tokio::test(start_paused = true)]
async fn timeout_fails_without_retrying() {
    let mut task = delay();
    let start = Instant::now();
    assert_eq!(
        execute(&mut task, SHORT).await,
        Err(ExecutionError::TimedOut(SHORT))
    );
    assert_eq!(start.elapsed(), SHORT);
    assert_eq!((task.status(), task.attempts()), (Failed, 1));
}

#[tokio::test(start_paused = true)]
async fn zero_timeout_does_not_start() {
    let mut task = delay();
    assert_eq!(
        execute(&mut task, Duration::ZERO).await,
        Err(ExecutionError::ZeroTimeout)
    );
    assert_eq!((task.status(), task.attempts()), (Pending, 0));
}

#[tokio::test(start_paused = true)]
async fn rejects_an_already_running_task() {
    let mut task = delay();
    task.transition_to(Running).unwrap();
    assert_eq!(
        execute(&mut task, LONG).await,
        Err(ExecutionError::Transition(TaskError::InvalidTransition {
            from: Running,
            to: Running
        }))
    );
    assert_eq!((task.status(), task.attempts()), (Running, 1));
}

#[tokio::test(start_paused = true)]
async fn explicit_retry_can_exhaust_attempts() {
    let mut task = delay();
    assert_eq!(
        execute(&mut task, SHORT).await,
        Err(ExecutionError::TimedOut(SHORT))
    );
    task.transition_to(Pending).unwrap();
    assert_eq!(task.attempts(), 1);
    assert_eq!(
        execute(&mut task, SHORT).await,
        Err(ExecutionError::TimedOut(SHORT))
    );
    assert_eq!(
        task.transition_to(Pending),
        Err(TaskError::AttemptsExhausted)
    );
    assert_eq!((task.status(), task.attempts()), (Failed, 2));
}
