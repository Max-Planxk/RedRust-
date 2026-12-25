# REDRUST — Phase 3: localhost HTTP coordinator

## Two-worker demo

From the workspace root, with port 8080 free and curl 7.82+:

```sh
bash demo-phase3.sh
```

The script builds the workspace, starts a fresh coordinator, queues two delays
and a sum, and starts two independent worker processes. Look for two different
worker IDs on the `Running` tasks, then a successful delay, a `timed_out`
failure and a sum of 42. Each should show one attempt. The script stops all
three processes on exit. Scheduling determines which worker claims first.

To run interactively, start the coordinator in one terminal:

```sh
cargo build --workspace
target/debug/redrust-coordinator
```

In a second terminal:

```sh
base=http://127.0.0.1:8080
curl --noproxy '*' "$base/health"
curl --noproxy '*' "$base/tasks" --json '{"payload":{"type":"delay","milliseconds":5000},"timeout_ms":6000,"max_attempts":2}'
curl --noproxy '*' "$base/tasks" --json '{"payload":{"type":"sum","values":[12,-2,32]},"timeout_ms":1000,"max_attempts":1}'
target/debug/network-worker --coordinator "$base" --worker-id alpha &
a=$!
target/debug/network-worker --coordinator "$base" --worker-id beta &
b=$!
curl --noproxy '*' "$base/tasks"
sleep 6
curl --noproxy '*' "$base/tasks"
# Substitute an id from the submission response:
curl --noproxy '*' "$base/tasks/REPLACE_WITH_ID"
kill -INT "$a" "$b"
```

Stop the coordinator with Ctrl+C after workers finish. Give each process a
distinct ID (1–64 ASCII letters, digits, `.`, `_` or `-`); there is no worker
registry. Use only on a trusted machine. The server binds exclusively to
127.0.0.1:8080. Workers accept HTTP origins on 127.0.0.1 or localhost,
normalize to IPv4 loopback, and disable redirects and proxies.

## HTTP and state ownership

Axum's router selects a handler by HTTP method and path. `Path` extracts
the task ID, `State` supplies the shared store and `Json` converts between
HTTP bodies and Serde data transfer objects (DTOs) in `redrust-protocol`.
The `type` field selects a payload or outcome variant. Request DTOs reject
unknown fields; callers cannot supply attempt counts or run commands.

| Route | Successful response |
|---|---|
| `GET /health` | 200 `{"ready":true}` |
| `POST /tasks` | 201 Pending task with generated UUID |
| `GET /tasks`, `GET /tasks/{id}` | 200 task summaries or one summary, including `result` (initially null) |
| `POST /workers/claim` | 200 claim or 204 with no body when empty |
| `POST /tasks/{id}/complete` | 200 updated task, including a typed success or failure |

For example, `{"worker_id":"alpha"}` claims the oldest pending task. The
response includes `id`, `payload`, `timeout_ms` and a fresh UUID `claim_token`.
Only the claim response exposes the token. A completion for the example sum:

```json
{"worker_id":"alpha","claim_token":"REPLACE_WITH_TOKEN","outcome":{"type":"sum","total":42}}
```

Other outcomes include `{"type":"delay","milliseconds":5000}` and
`{"type":"failed","reason":"timed_out"}`. The coordinator checks ownership,
Running status and outcome compatibility. It trusts workers to compute totals
and report execution errors honestly. Tokens correlate claims; the service
has no user authentication.

Errors have form `{"error":"..."}`: 400 malformed JSON, 404 missing task or
route, 405 wrong method, 409 mismatched or inactive claim, 413 body over
16 KiB, 415 missing JSON content type, 422 invalid fields or bounds, and
503 when all 1,024 task slots are occupied. Finished tasks stay in memory
until restart. `timeout_ms` is 1–60,000; core payload and budget limits follow below.

One `Arc<Mutex<Store>>` gives handlers shared ownership and exclusive access
to the FIFO and task map together. Removing a queue entry, marking it Running
and recording its owner and token happen in one critical section. Completion
checks and updates use the same mutex. No network wait or execution holds it.
Only the coordinator's transition to Running counts toward `max_attempts`.
Each worker builds a temporary one-attempt task for the existing Tokio
executor and sends back just the outcome and claim credentials.

Workers wait 500 ms after an empty claim, limit each HTTP request to 5 s
and finish an in-flight poll and report on Ctrl+C. Request errors stop the
worker. There are no automatic retries or leases. An interrupted worker or
lost HTTP response can leave a task Running until Phase 4/5 recovery is
implemented. Restarting the coordinator loses **all** state.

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
