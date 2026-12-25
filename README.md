# REDRUST — Phase 6: REDRUST Control Center

The React + TypeScript dashboard monitors the coordinator and submits typed
Sum and Delay tasks. Everything runs on trusted IPv4 loopback. There is no
authentication: keep the service local and do not forward its ports.

## Start the dashboard

From the workspace root with Rust and Node 22.12+ (tested on Node 22.23.4,
npm 10.9.9):

```sh
cd dashboard
npm install
npm test
npm run build
cd ..
cargo build --workspace
REDRUST_STORAGE=memory target/debug/redrust-coordinator
```

Open **http://127.0.0.1:8080/**. Axum serves `dashboard/dist/index.html`
at `/` and the built bundles under `/assets`. Rebuilding the frontend
updates those files without recompiling Rust. Without a build, the UI
returns 404 and the API and CLI workers still work. Navigation uses hash
URLs (`/#/tasks`, `/#/workers`) to keep API paths separate.

In two other terminals, from the workspace root:

```sh
target/debug/network-worker --coordinator http://127.0.0.1:8080 --worker-id alpha
```

```sh
target/debug/network-worker --coordinator http://127.0.0.1:8080 --worker-id beta
```

Use **New task** to submit a sum (`12, -2, 32`), a delay, or a delay longer
than its timeout to watch retries. Workers exit gracefully on Ctrl+C. For
Redis persistence, use the Redis configuration below instead of the memory
coordinator. Only one coordinator can use port 8080 at a time.

For hot reload, leave Axum running and run `npm run dev` in `dashboard/`.
Open **http://127.0.0.1:5173/**. Vite proxies the public monitoring and
submission routes to Axum. No browser configuration or Redis URL is needed.

## Dashboard architecture

```text
React pages → useMonitor → typed HTTP client → Axum → memory or Redis
     │                                         ↑
     └────── validated POST /tasks ─────────────┘
                          CLI workers → claim / complete
```

- Overview counts real tasks by status and splits Pending into ready and
  delayed using `retry_at_ms`. Chart percentages use all retained tasks.
  The queue prioritizes running and pending tasks; the API has no creation
  timestamp. Click a status card to filter the task list.
- Tasks searches IDs and worker names, filters by status and paginates
  results. The detail dialog shows the UUID, attempts, timeout, assignment,
  deadlines, last failure and typed outcome. Form validation mirrors core
  bounds. Submission is single-flight and never automatically retried.
- Workers groups the current `worker_id` values on task records. An active
  assignment means Running. There are no heartbeats. Requeue clears the
  previous owner, so this view cannot reconstruct every previous attempt.
- Visible tabs read `GET /health`, `GET /tasks` and, when selected,
  `GET /tasks/{id}` sequentially. Each poll finishes before scheduling
  the next one second later. Hidden tabs abort polling; returning refreshes
  immediately. Failed polls back off up to 16 seconds. The last complete
  snapshot stays visible and is marked stale on failure or after four
  seconds without a refresh. Initial loading and outages show no invented
  counts. The readiness check covers coordinator storage; the existing API
  does not identify which backend is configured.
- Deadlines come from the coordinator. Browser-local countdowns are
  approximate because Redis uses server time and memory uses an anchored
  monotonic clock. A countdown reaching zero never changes task state in
  the UI. No private claim token, Redis secret or new persisted field is
  required. All icons and styles ship locally.

## Browser verification

Use a **dedicated** Redis instance as described below, a fresh namespace,
the built dashboard and no other workers. From the workspace root:

```sh
REDRUST_STORAGE=redis REDRUST_REDIS_URL=redis://127.0.0.1:16389/ \
  REDRUST_NAMESPACE="browser-$(date +%s)" REDRUST_LEASE_GRACE_MS=500 \
  target/debug/redrust-coordinator
```

In a second terminal:

```sh
cd dashboard
CHROME_BIN=/path/to/local/chrome npm run test:browser
```

The Playwright Core script uses an existing Chrome/Chromium executable.
It starts CLI workers, kills its own alpha worker during a task, verifies
reassignment, submits tasks through the UI and exercises filtering, keyboard
dismissal, stale-data handling and reconnection. It stops its own workers.
The task records remain in the test namespace. Generated screenshots are
local and ignored by Git: `dashboard/screenshots/overview.png`, `mobile.png`,
`recovery.png`, `workers-mobile.png` and `tasks-mobile.png`.

Verified with Chrome for Testing 159 at 1440×960, 390×844 and 320×720.
The UI showed sum 42 and a 1,800 ms delay succeeding on attempt 1,
a 1,000 ms delay with a 100 ms timeout failing on attempt 2, and a
2,500 ms delay succeeding on beta's second attempt after alpha was killed.
A separate controlled Redis outage check preserved the last snapshot,
displayed a 503 warning and returned to Live after restart. The browser
test uses temporary offline mode to exercise the stale state without
stopping any service. The frontend suite passed 9 tests; the Rust suite
passed 24 default tests and 8 separately enabled Redis tests.

## Phase 5: task leases, bounded retries and crash recovery

The coordinator supports two storage backends. Both serve the same Phase 3
HTTP routes, JSON types, validation rules and status codes. `redrust-core`
remains dependency-free. Workers still use the HTTP API and the Tokio executor.

## Crash recovery demonstration

Run from the workspace root on Linux with Rust, Python 3, rootless Podman
and free loopback ports 8080 and 16390. Run the demos one at a time.

```sh
python3 demo-phase5.py
```

This creates a dedicated Redis 7.4 container with an anonymous AOF volume.
The script submits a 1,500 ms Delay with a 3,000 ms timeout, 500 ms grace
and two attempts. After confirming ownership over HTTP it kills its own
alpha process. It restarts both the coordinator and Redis during the lease
and again during backoff, checking the stored deadlines and FIFO. The test
harness reads alpha's original token privately from its isolated Redis hash
to simulate a late completion. Workers only use HTTP. The script cleans up
its child processes, container and volume.

Observed output (excluding worker and listener logs):

```text
alpha killed during attempt 1
Running lease survived coordinator and Redis AOF restart
lease_expired: Pending, attempt count still 1
Retry deadline survived AOF restart; one ready FIFO entry
beta succeeded on attempt 2; stale alpha reports rejected (409)
timed_out: Failed after 2 attempts; no remaining deadlines
```

## Scheduling and guarantees

```text
                       claim: fresh token, lease, attempts += 1
  ready FIFO (Pending) ────────────────────────────────────────► Running
         ▲                                                        │
         │                                        success ────────┤──► Succeeded
         │                                                        │
         │                                    timeout, expiry or permanent failure
         │                                                        ▼
         │                                                       Failed
         │                                                        │
         │                                retryable and budget remains
         │                                                        ▼
         └──────── scheduler promotes when due ───── delayed (Pending)
```

**Lease and fencing.** A lease is the time window in which a worker owns an
attempt. It lasts `timeout_ms + REDRUST_LEASE_GRACE_MS` from claim. A fixed
window works because the task types have bounded inputs and execution times.
Grace allows for request delivery, scheduling and reporting. There are no
heartbeats or extensions. Every assignment gets a new random token, even
when the same worker claims the task again. Checking worker ID, token,
Running status and `now < lease_expires_at_ms` fences off obsolete attempts.
An expired completion receives 409 even before the next scheduler pass.

**Retry policy.** `timed_out` and coordinator-generated `lease_expired` are
retryable. A worker attempting to report `lease_expired` receives 422 for
an otherwise valid claim. `sum_overflow` is permanent. Successful tasks and
failures with exhausted budgets stay terminal. For a retry, the coordinator
applies `Running → Failed → Pending`, clears owner, token, lease and result,
and retains `last_failure`. The wait after attempt `n` is
`min(500 × 2^(n-1), 8000)` ms: 500, 1000, 2000, 4000, then 8000. Only the
next claim consumes another attempt. Retries reuse the original payload and
timeout; a consistently overlong Delay will exhaust its budget.

Task summaries add three nullable fields: `lease_expires_at_ms`, `retry_at_ms`
(Unix milliseconds) and `last_failure` (retained even after later success).
A delayed retry is Pending with `retry_at_ms` set and is absent from the ready
FIFO. A successful completion request can therefore return HTTP 200 with
status Pending and a null result when a retry has been scheduled.

**Scheduler.** Tokio checks up to 32 due entries per pass, waiting 100 ms
between passes. Storage errors are logged and double the wait up to 5 seconds;
a successful scan resets it. Memory uses a Unix-time anchor plus Tokio's
monotonic clock, which tests pause and advance. Redis uses `TIME` inside
Lua for both scheduling and deadline checks. A sorted set stores one score
per active deadline. The scheduler reads a bounded range, then rechecks the
exact task record, score and current time atomically for each transition.
Several schedulers can inspect the same deadline; only one can commit it.

**Delivery limits.** REDRUST provides bounded, at-least-once-style recovery.
Exactly-once execution is not guaranteed. A worker may finish just before a
lost report or a process pause, and another worker can execute that task
again. Fencing protects the accepted result; it cannot stop an old process
or undo side effects. Lost claim responses can consume attempts without any
execution. Recovery needs a running coordinator, available storage and workers.
Scheduler backlog, Redis clock changes and network delays affect timing.
Memory state disappears on restart. Redis persistence depends on its volume
and durability settings. Before upgrading a Phase 4 namespace, drain Running
tasks or use a fresh namespace: legacy Running records have no lease and
fail validation. Pending and terminal Phase 4 records remain readable.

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
All four typed results verified; timeout exhausted two attempts
```

The first completed sum and the worker sum both returned 42. The 2,000 ms
delay succeeded; the 3,000 ms delay timed out at 1,000 ms twice.

## Configuration and persistent local setup

| Environment variable | Default | Meaning |
|---|---|---|
| `REDRUST_STORAGE` | `memory` | `memory` for the original demo or `redis` for persistence |
| `REDRUST_REDIS_URL` | `redis://127.0.0.1:6379/` | Redis 7+ on 127.0.0.1 or localhost |
| `REDRUST_NAMESPACE` | `local` | 1–64 ASCII letters, digits, `.`, `_` or `-` |
| `REDRUST_LEASE_GRACE_MS` | `2000` | Additional time per lease, 100–30,000 ms |

Invalid configuration fails at startup. With Redis selected, the coordinator
can start while Redis is down. It opens a Tokio Redis connection per operation
(1 s connect and 2 s response timeouts). `/health` checks access to the list,
hash and sorted set and write permissions. Backend outages return HTTP 503 with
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
namespace has three keys:

| Key | Redis type | Contents |
|---|---|---|
| `redrust:<namespace>:pending` | List | FIFO of task UUIDs; append at the right, claim at the left |
| `redrust:<namespace>:tasks` | Hash | UUID → JSON record containing `payload`, private `claim_token` and `view` (including lease, retry deadline, last failure and typed result) |
| `redrust:<namespace>:deadlines` | Sorted set | UUID scored by lease expiry or retry eligibility; ready and terminal tasks have no score |

Reads rebuild each task through `Task::new`, replay legal transitions and
check attempts, status, worker, token and outcome. Invalid records fail closed.
The hash contains all states, so completed tasks still occupy capacity.
Listing reads the bounded hash and sorts by ID; FIFO order comes from the list.

Redis runs each Lua script without interleaving other clients. Scripts cannot
roll back earlier commands on runtime errors, so the coordinator validates
and serializes the candidate first. Scripts check key types and preflight
permissions for subsequent writes before the first mutation.

1. **Submit:** check hash size, ID uniqueness and queue length, then `HSET`
   the Pending record and `RPUSH` its ID in one script.
2. **Claim:** inspect the head without popping. Rust validates the record,
   performs `Pending → Running` once and prepares the worker ID and token.
   Lua compares both the current head and the exact original record bytes
   before storing the updated record, indexing its lease and popping the head atomically. If
   another worker won, examine the new head. This consumes no extra attempt.
3. **Complete:** Rust verifies Running status, worker, token and typed outcome.
   Lua checks expiry, replaces only the exact record that passed those checks
   and removes or replaces the deadline. A concurrent
   completion changes those bytes, so the loser receives 409. A terminal
    record has no active token.
4. **Recover:** `storage/update.lua` uses the same conditional update for
   expiry or promotion. Promotion checks FIFO absence, clears the retry
   deadline and appends once. A future deadline cannot be processed early.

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

The default suite covers memory and unavailable Redis. Eight live tests are
opt-in. With the dedicated Redis above running, each uses a fresh UUID
namespace. Test keys remain in that dedicated instance; no database is flushed.

```sh
REDRUST_TEST_REDIS_URL=redis://127.0.0.1:16389/ \
  cargo test -p redrust-coordinator -- --ignored

# Reuse the original two-worker demo on an empty Redis namespace (8080 free).
REDRUST_STORAGE=redis REDRUST_REDIS_URL=redis://127.0.0.1:16389/ \
  REDRUST_NAMESPACE="demo-$(date +%s)" bash demo-phase3.sh
```

The live suite covers FIFO and completion checks, 16 simultaneous claims,
concurrent completions across coordinator instances, corrupt records and
wrong key types, contention for the last of 1,024 slots, durable retries,
competing schedulers and a completion racing expiry. The Python demos add
real process restarts and AOF checks.

Phase 5 verification: `cargo test --workspace` passed 24 tests with 8
opt-in tests ignored. The separate live Redis command passed all 8 (one
storage race and seven HTTP tests). Formatting, Clippy with warnings denied,
the workspace build and the Phase 3–5 demonstrations passed.

## Phase 3 two-worker demo (memory)

From the workspace root, with port 8080 free and curl 7.82+:

```sh
REDRUST_STORAGE=memory bash demo-phase3.sh
```

The script builds the workspace, starts a fresh coordinator, queues two delays
and a sum, and starts two independent worker processes. Look for two different
worker IDs on the `Running` tasks, then a successful delay, a `timed_out`
failure and a sum of 42. The timeout takes two attempts, the others one. The script stops all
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
| `POST /tasks/{id}/complete` | 200 updated task with a terminal result or delayed retry |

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
and finish an in-flight poll and report on Ctrl+C. They allow two additional
HTTP attempts after 200 and 400 ms for connection failures or a 503 on claim,
and transport errors or 5xx on completion. Retransmission uses the same report
and token without rerunning the executor. A 409 discards the stale or duplicate
report and resumes polling. Other permanent errors or exhausted HTTP retries
stop the worker. An ambiguous claim with no usable response is never executed.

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

In the standalone execution library retries remain explicit. After a timeout, a caller can use a longer limit:

```rust
task.transition_to(TaskStatus::Pending)?; // fails if attempts are exhausted
let output = execute(&mut task, Duration::from_secs(2)).await?;
```

Cancelling the outer `execute` future after it starts can leave the task
`Running`. A process crash loses local state. In network mode the coordinator
tracks its own copy and detects missing reports through lease expiry.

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
