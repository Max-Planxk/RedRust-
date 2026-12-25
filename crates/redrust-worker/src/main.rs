use redrust_core::{Task, TaskError, TaskKind};
use redrust_worker::execute;
use std::time::{Duration, Instant};

async fn report(mut task: Task, limit_ms: u64) {
    let result = execute(&mut task, Duration::from_millis(limit_ms)).await;
    println!("{}: {result:?}, status={:?}", task.id(), task.status());
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), TaskError> {
    let sum = Task::new(
        "sum".into(),
        TaskKind::Sum {
            values: vec![12, -2, 32],
        },
        1,
    )?;
    let short = Task::new(
        "short-delay".into(),
        TaskKind::Delay { milliseconds: 200 },
        1,
    )?;
    let long = Task::new(
        "long-delay".into(),
        TaskKind::Delay { milliseconds: 2000 },
        1,
    )?;

    let start = Instant::now();
    tokio::join!(report(sum, 1000), report(short, 1000), report(long, 100));
    println!("Batch elapsed: {:?}", start.elapsed());
    Ok(())
}
