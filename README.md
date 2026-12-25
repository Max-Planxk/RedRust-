# REDRUST — Phase 2: local asynchronous execution

## Task model

`redrust-core` is a standard-library-only Rust library. It validates tasks and
tracks their state in memory. It does not run tasks, store them or accept code.

`Task::new` takes a caller-supplied nonblank ID (up to 64 UTF-8 bytes), a
`TaskKind` and a limit of 1–10 total attempts. ID uniqueness is up to the caller.

- `Sum`: 1–1,000 signed integers, each from −1,000,000 to 1,000,000 inclusive.
  Even the largest possible total fits in `i64`.
- `Delay`: 1–60,000 milliseconds of simulated work.

Tasks start `Pending` with zero attempts. `transition_to` allows:

```text
Pending → Running → Succeeded
             ↓
           Failed → Pending (only if attempts remain)
```

Entering `Running` counts one attempt, including the first run. A rejected
transition returns a `TaskError` and leaves the task unchanged.

## Local worker

`redrust-worker` provides `execute(&mut task, limit).await` on a Tokio runtime
with timers enabled. A zero `Duration` or an invalid start leaves the task
unchanged. Each accepted call starts exactly one attempt:

- `Sum` uses checked `i64` addition and returns `ExecutionOutput::Sum(total)`.
- `Delay` awaits `tokio::time::sleep` and returns the requested milliseconds.

Success sets `Succeeded`. Overflow or a timeout sets `Failed` and returns an
`ExecutionError`. Tokio drops the inner future on timeout. Timeouts are
cooperative: the bounded sum runs without yielding and cannot be interrupted
mid-calculation.

Retries are explicit. After a timeout, a caller can use a longer limit:

```rust
task.transition_to(TaskStatus::Pending)?; // fails if attempts are exhausted
let output = execute(&mut task, Duration::from_secs(2)).await?;
```

Cancelling the outer `execute` future after it starts can leave the task
`Running`. A process crash loses in-memory state. Durable tracking and
recovery from cancellation or crashes belong to a later coordinator.

## Run locally

From the workspace root with stable Rust (edition 2024):

```sh
cargo fmt --all
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p redrust-worker
```

The demo uses `tokio::join!` to poll three independent futures concurrently
on one thread. A sum and a 200 ms delay succeed; a 2 s delay times out after
100 ms. Expect roughly 200 ms for the batch. All work stays in one process.
Worker tests use Tokio's paused clock to avoid real-time waits.
