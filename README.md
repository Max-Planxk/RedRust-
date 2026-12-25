# REDRUST — Phase 4: Redis persistence and atomic scheduling

The coordinator supports two storage backends. Both serve the same Phase 3
HTTP routes, JSON types, validation rules and status codes. `redrust-core`
remains dependency-free. Workers still use the HTTP API and the Tokio executor.

## Quick persistence and two-worker check

From the workspace root on Linux with Rust, Python 3, rootless Podman and
ports 8080 and 16390 free:

```sh
python3 demo-phase4.py
```

This builds the binaries, starts a private Redis 7.4 container with an
anonymous AOF volume and creates four tasks. It compares all task summaries
before and after a coordinator restart, stops Redis with the coordinator
still running, checks the outage responses, restarts Redis on the same
volume and compares the summaries again. Two independent workers then drain
the queue. The script checks the worker IDs, typed results and attempt counts
and removes its own container and anonymous volume on exit.

Observed output (worker logs and process IDs omitted):

```text
Coordinator restart: 3 Pending, 1 Succeeded preserved
Redis offline: /health and /tasks returned JSON 503
Redis AOF restart: identical tasks
All four typed results verified, one attempt each
```

The first completed sum and the worker sum both returned 42. The 2,000 ms
delay succeeded; the 3,000 ms delay timed out at 1,000 ms.

## Configuration and persistent local setup

| Environment variable | Default | Meaning |
|---|---|---|
| `REDRUST_STORAGE` | `memory` | `memory` for the original demo or `redis` for persistence |
| `REDRUST_REDIS_URL` | `redis://127.0.0.1:6379/` | Redis 7+ on 127.0.0.1 or localhost |
| `REDRUST_NAMESPACE` | `local` | 1–64 ASCII letters, digits, `.`, `_` or `-` |

Invalid configuration fails at startup. With Redis selected, the coordinator
can start while Redis is down. It opens a Tokio Redis connection per operation
(1 s connect and 2 s response timeouts). `/health` checks access to the list
and hash and write permissions. Backend outages return HTTP 503 with
`{"error":"task storage unavailable"}`. There is no fallback to memory.
Keep credentials out of source control and pass configuration only to the
coordinator. Use this setup on a trusted local machine.

For a reusable **dedicated** instance, use an unused name, volume and port:

```sh
podman run -d --name redrust-local --network host \
  -v redrust-local-data:/data docker.io/library/redis:7.4-alpine \
  redis-server --bind 127.0.0.1 --port 16389 --dir /data \
  --appendonly yes --appendfsync always --save ''
podman exec redrust-local redis-cli -p 16389 PING
podman exec redrust-local redis-cli -p 16389 INFO persistence

REDRUST_STORAGE=redis REDRUST_REDIS_URL=redis://127.0.0.1:16389/ \
  REDRUST_NAMESPACE=local cargo run -p redrust-coordinator
```

Use the curl and worker commands below in another terminal. Stop the
coordinator with Ctrl+C and repeat the same command to read the same tasks.
To restart just this Redis instance:

```sh
podman stop redrust-local
podman start redrust-local
```

The append-only file (AOF) logs mutations to `/data`. Redis replays the log
when starting again. `appendfsync always` requests disk synchronization for
each write batch, trading throughput for durability. Scheduled snapshots are
disabled here. Keep the volume, URL, database and namespace the same to reuse
the data. Stopping the container preserves its named volume.

## Storage layout and atomicity

`crates/redrust-coordinator/src/storage.rs` dispatches to the mutex-protected
memory store or the async Redis backend in `storage/persistent.rs`. Each
namespace has two keys:

| Key | Redis type | Contents |
|---|---|---|
| `redrust:<namespace>:pending` | List | FIFO of task UUIDs; append at the right, claim at the left |
| `redrust:<namespace>:tasks` | Hash | Index mapping each UUID to a JSON record containing `payload`, private `claim_token`, and `view` (ID, status, attempts, budget, timeout, worker ID and typed result) |

Reads rebuild each task through `Task::new`, replay legal transitions and
check attempts, status, worker, token and outcome. Invalid records fail closed.
The hash contains all states, so completed tasks still occupy capacity.
Listing reads the bounded hash and sorts by ID; FIFO order comes from the list.

Redis runs each Lua script without interleaving other clients. Scripts cannot
roll back earlier commands on runtime errors, so the coordinator validates
and serializes the candidate first. Scripts check key types and preflight
the second write's permissions before changing either key.

1. **Submit:** check hash size, ID uniqueness and queue length, then `HSET`
   the Pending record and `RPUSH` its ID in one script.
2. **Claim:** inspect the head without popping. Rust validates the record,
   performs `Pending → Running` once and prepares the worker ID and token.
   Lua compares both the current head and the exact original record bytes
   before storing the updated record and popping the head atomically. If
   another worker won, examine the new head. This consumes no extra attempt.
3. **Complete:** Rust verifies Running status, worker, token and typed outcome.
   Lua replaces only the exact record that passed those checks. A concurrent
   completion changes those bytes, so the loser receives 409. A terminal
   record has no active token.

Workers must use HTTP: direct Redis access would expose claim tokens and
allow writes outside the coordinator's validation and scheduling rules.
The demo assumes a dedicated standalone Redis instance with no eviction,
expiry or external edits. A lost response can leave a committed operation
with an unknown outcome. Persistence does not provide exactly-once execution.

## Verification

```sh
cargo fmt --all
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace
```

The default suite covers memory and unavailable Redis. Five live tests are
opt-in. With the dedicated Redis above running, each uses a fresh UUID
namespace. Test keys remain in that dedicated instance; no database is flushed.

```sh
REDRUST_TEST_REDIS_URL=redis://127.0.0.1:16389/ \
  cargo test -p redrust-coordinator --test http -- --ignored

# Reuse the original two-worker demo on an empty Redis namespace (8080 free).
REDRUST_STORAGE=redis REDRUST_REDIS_URL=redis://127.0.0.1:16389/ \
  REDRUST_NAMESPACE="demo-$(date +%s)" bash demo-phase3.sh
```

The live suite covers FIFO and completion checks, 16 simultaneous claims,
concurrent completions across coordinator instances, corrupt records and
wrong key types, and contention for the last of 1,024 slots.

## Phase 3 two-worker demo (memory)

From the workspace root, with port 8080 free and curl 7.82+:

```sh
REDRUST_STORAGE=memory bash demo-phase3.sh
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
503 when all 1,024 task slots are occupied or storage is unavailable.
`timeout_ms` is 1–60,000; core payload and budget limits follow below.

In memory mode, a shared mutex gives handlers exclusive access
to the FIFO and task map together. Removing a queue entry, marking it Running
and recording its owner and token happen in one critical section. Completion
checks and updates use the same mutex. No network wait or execution holds it.
Only the coordinator's transition to Running counts toward `max_attempts`.
Each worker builds a temporary one-attempt task for the existing Tokio
executor and sends back just the outcome and claim credentials.

Workers wait 500 ms after an empty claim, limit each HTTP request to 5 s
and finish an in-flight poll and report on Ctrl+C. Request errors stop the
worker. There are no automatic retries or leases. An interrupted worker or
lost HTTP response can leave a task Running indefinitely. **Worker crash
recovery is deferred to Phase 5.** Redis retains Running tasks across restarts;
memory mode loses all tasks when the coordinator stops.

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
