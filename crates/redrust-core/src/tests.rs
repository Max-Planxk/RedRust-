use super::TaskStatus::*;
use super::*;

fn delay(ms: u64) -> TaskKind {
    TaskKind::Delay { milliseconds: ms }
}

#[test]
fn valid_tasks_start_pending() {
    let mut values = vec![MAX_ABS_VALUE; MAX_VALUES];
    values[0] = -MAX_ABS_VALUE;
    let task = Task::new(
        "a".repeat(MAX_ID_BYTES),
        TaskKind::Sum { values },
        MAX_ATTEMPTS,
    )
    .unwrap();
    assert_eq!(task.id().len(), MAX_ID_BYTES);
    assert!(matches!(task.kind(), TaskKind::Sum { .. }));
    assert_eq!(task.status(), Pending);
    assert_eq!(task.attempts(), 0);
    assert_eq!(task.max_attempts(), MAX_ATTEMPTS);
    assert!(Task::new("wait".into(), delay(MAX_DELAY_MS), 1).is_ok());
}

#[test]
fn rejects_invalid_ids_and_attempt_limits() {
    for id in ["  ".into(), "é".repeat(MAX_ID_BYTES)] {
        assert_eq!(
            Task::new(id, delay(1), 1).unwrap_err(),
            TaskError::InvalidId
        );
    }
    for n in [0, MAX_ATTEMPTS + 1] {
        assert_eq!(
            Task::new("id".into(), delay(1), n).unwrap_err(),
            TaskError::InvalidMaxAttempts(n)
        );
    }
}

#[test]
fn rejects_invalid_sums() {
    for n in [0, MAX_VALUES + 1] {
        let kind = TaskKind::Sum { values: vec![0; n] };
        assert_eq!(
            Task::new("id".into(), kind, 1).unwrap_err(),
            TaskError::InvalidValueCount(n)
        );
    }
    for value in [i64::MIN, -MAX_ABS_VALUE - 1, MAX_ABS_VALUE + 1] {
        let kind = TaskKind::Sum {
            values: vec![value],
        };
        assert_eq!(
            Task::new("id".into(), kind, 1).unwrap_err(),
            TaskError::ValueOutOfRange(value)
        );
    }
}

#[test]
fn rejects_invalid_delays() {
    for ms in [0, MAX_DELAY_MS + 1] {
        assert_eq!(
            Task::new("id".into(), delay(ms), 1).unwrap_err(),
            TaskError::InvalidDelay(ms)
        );
    }
}

#[test]
fn retry_counts_only_when_started() {
    let mut task = Task::new("id".into(), delay(1), 2).unwrap();
    task.transition_to(Running).unwrap();
    task.transition_to(Failed).unwrap();
    task.transition_to(Pending).unwrap();
    assert_eq!(task.attempts(), 1);
    task.transition_to(Running).unwrap();
    task.transition_to(Succeeded).unwrap();
    assert_eq!(task.attempts(), 2);
    assert_eq!(task.status(), Succeeded);
}

#[test]
fn repeated_start_preserves_the_only_attempt() {
    let mut task = Task::new("id".into(), delay(1), 1).unwrap();
    task.transition_to(Running).unwrap();
    assert_eq!(
        task.transition_to(Running),
        Err(TaskError::InvalidTransition {
            from: Running,
            to: Running
        })
    );
    assert_eq!(task.status(), Running);
    assert_eq!(task.attempts(), 1);
    task.transition_to(Succeeded).unwrap();
    assert_eq!(task.status(), Succeeded);
    assert_eq!(task.attempts(), 1);
}

#[test]
fn exhausted_task_stays_failed() {
    let mut task = Task::new("id".into(), delay(1), 1).unwrap();
    task.transition_to(Running).unwrap();
    task.transition_to(Failed).unwrap();
    assert_eq!(
        task.transition_to(Pending),
        Err(TaskError::AttemptsExhausted)
    );
    assert_eq!(task.status(), Failed);
    assert_eq!(task.attempts(), 1);
}

#[test]
fn illegal_transitions_preserve_state() {
    let mut task = Task::new("id".into(), delay(1), 2).unwrap();
    for (from, to) in [
        (Pending, Succeeded),
        (Running, Running),
        (Succeeded, Pending),
    ] {
        if task.status() != from {
            task.transition_to(from).unwrap();
        }
        let before = task.attempts();
        assert_eq!(
            task.transition_to(to),
            Err(TaskError::InvalidTransition { from, to })
        );
        assert_eq!(task.status(), from);
        assert_eq!(task.attempts(), before);
    }
}
