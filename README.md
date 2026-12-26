<p align="center">
  <img src="assets/dmsy.png" alt="REDRUST Banner" width="100%" />
</p>
# REDRUST · v1.0

REDRUST is an educational Rust task queue. Submit a **Sum** or **Delay** in
Control Center, follow it through a worker process, then interrupt the worker
and watch a bounded retry. The same coordinator supports an in-memory demo
and a persistent Redis queue. Tasks cannot contain shell commands or code.

```text
Browser · React / TypeScript
        │ same-origin JSON + static assets
        ▼
Axum coordinator ◄──── authenticated HTTP ──── Tokio workers alpha, beta
        │   └── ephemeral heartbeat registry       (independent processes)
        │
        ├── memory: FIFO + task map
        └── Redis: ready list + task hash + deadline index → AOF volume
```

The dependency-free core validates transitions. Serde defines the wire types,
Tokio schedules execution and recovery, and Redis Lua scripts serialize
competing updates. Vite builds the dashboard. Axum serves it at `/` when
assets exist; the API also runs without a frontend build.

## Quick start: persistent container demo

Use Linux with Git, Bash, Python 3, curl 7.82+ and rootless Podman with
Netavark and secrets support (tested with Podman 6.2.1 on x86-64).
Reserve loopback port 18080 and the `10.89.76.0/24` and
`10.89.77.0/24` subnets. Image and dependency downloads require network access.
Run from the repository root after checking out the revision you want to build:

```bash
git clone https://github.com/Max-Planxk/RedRust-.git RedRust
cd RedRust
bash scripts/stack.sh build
bash scripts/stack.sh start
curl --noproxy '*' -fsS http://127.0.0.1:18080/health
```

Open **[Control Center](http://127.0.0.1:18080/)** and select **New task**.
Try a 6,500 ms delay with an 8,500 ms timeout and two total attempts. Open
**Workers** to see last-seen times updating during execution.

```bash
bash scripts/stack.sh logs coordinator
bash scripts/stack.sh logs alpha       # also beta or redis
podman port redrust-v1-coordinator    # 8080/tcp -> 127.0.0.1:18080
podman port redrust-v1-redis          # no mapping
bash scripts/stack.sh restart         # recreate containers with retained data
bash scripts/stack.sh stop            # stop workers first; keep AOF and secret
```

`start` refuses existing container names. After a partial start inspect logs,
then use `stop` before retrying. The script checks ownership labels and leaves
the named `redrust-v1-aof` volume, networks and `redrust-v1-worker` Podman
secret in place. Rebuild and restart after source changes. The multi-stage
Containerfile pins base images by digest and uses `cargo build --locked` and
`npm ci`. Runtime containers run as non-root with dropped capabilities.

Only the coordinator connects to both internal networks. Rootless Podman
can target either interface for loopback forwarding, so Axum listens on
port 8080 at both fixed `.10` addresses. Workers use the internal API
bridge at `10.89.76.10:8080`; Redis listens on the separate internal data
bridge at `10.89.77.11:6379`. Neither workers nor browsers need Redis access.
`REDRUST_NETWORK=private` selects these exact endpoints and requires worker
authentication. The script generates 32 random bytes once and mounts their
hex encoding read-only in Rust containers. Keep the Podman account trusted.

## Local development

Use Rust 1.95.0 with Cargo, rustfmt and Clippy, Node 22.22.0 and npm 10.
The following commands use the default memory store and trusted localhost:

```bash
cargo build --locked --workspace
(cd dashboard && npm ci && npm run build)
target/debug/redrust-coordinator
```

In separate terminals from the same checkout:

```bash
target/debug/network-worker --coordinator http://127.0.0.1:8080 --worker-id alpha
target/debug/network-worker --coordinator http://127.0.0.1:8080 --worker-id beta
```

Open http://127.0.0.1:8080/ or run `(cd dashboard && npm run dev)` for
the loopback Vite proxy on port 5173 targeting port 8080. Ctrl+C stops
each process; workers finish current work first. `cargo run --locked -p
redrust-worker` runs the standalone executor demo without a coordinator.

| Setting | Local default | Meaning |
|---|---|---|
| `REDRUST_NETWORK` | `local` | Loopback only; reserve `private` for the script |
| `REDRUST_PORT` | `8080` | Local coordinator TCP port |
| `REDRUST_STORAGE` | `memory` | Set `redis` for dedicated standalone Redis 7+ |
| `REDRUST_REDIS_URL` | `redis://127.0.0.1:6379/` | Local Redis only |
| `REDRUST_NAMESPACE` | `local` | Key partition; container default `release` |
| `REDRUST_LEASE_GRACE_MS` | `2000` | Additional 100–30,000 ms per attempt |
| `REDRUST_WORKER_TOKEN_FILE` | unset | Path to shared 64-hex-character secret |
| `REDRUST_WORKER_TOKEN` | unset | Alternative environment value; never set both |

### Two machines over an authorized SSH connection

Use only trusted hosts with existing SSH access and verified host keys.
This example uses a separate local coordinator on machine A. Generate a
fresh token **outside the repository**, in a new file:

```bash
mkdir -p "$HOME/.config/redrust"
export REDRUST_WORKER_TOKEN_FILE="$HOME/.config/redrust/demo.token"
python3 - <<'PY'
import os, secrets
os.umask(0o077)
with open(os.environ["REDRUST_WORKER_TOKEN_FILE"], "x") as f:
    f.write(secrets.token_hex(32))
PY
REDRUST_PORT=18081 target/debug/redrust-coordinator
```

Provision the same file on B through an approved encrypted secret transfer,
mode 0600. Never paste the token into arguments, logs, Git or frontend
settings. On B, replace `authorized-host-A` with your existing SSH alias:

```bash
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:18082:127.0.0.1:18081 authorized-host-A
```

In a second terminal on B, from the built checkout:

```bash
export REDRUST_WORKER_TOKEN_FILE="$HOME/.config/redrust/demo.token"
target/debug/network-worker --coordinator http://127.0.0.1:18082 --worker-id machine-b
```

On A submit at http://127.0.0.1:18081/ and check `machine-b` under Workers.
Stop the worker, tunnel and coordinator with Ctrl+C. Redis, if selected,
stays on A's loopback. No firewall changes or public listeners are needed.
This physical two-host procedure remains unverified.

## HTTP API

```bash
base=http://127.0.0.1:18080
curl --noproxy '*' "$base/tasks" --json '{"payload":{"type":"sum","values":[12,-2,32]},"timeout_ms":1000,"max_attempts":2}'
curl --noproxy '*' "$base/tasks" --json '{"payload":{"type":"delay","milliseconds":1000},"timeout_ms":100,"max_attempts":2}'
curl --noproxy '*' "$base/tasks"
curl --noproxy '*' "$base/workers"
```

| Request | Response |
|---|---|
| `GET /health` | Readiness; storage failure returns 503 |
| `POST /tasks` | 201 task view with generated UUID |
| `GET /tasks`, `GET /tasks/{id}` | Retained views or one task |
| `GET /workers` | Array of `worker_id`, `last_seen_ms` (Unix time), `recently_seen` |
| `POST /workers/heartbeat` | `{"worker_id":"alpha"}` → 204 |
| `POST /workers/claim` | Same input → 200 assignment with private claim token, or 204 empty |
| `POST /tasks/{id}/complete` | `worker_id`, `claim_token`, typed `outcome` → 200 updated view |

When configured, the last three routes require `Authorization: Bearer <secret>`
and reject missing or wrong credentials with 401 before mutation. The shared
secret authenticates trusted workers as a group. A distinct per-attempt
claim token fences completion. The dashboard never needs either credential.
Read and submission routes have no user authentication. Keep HTTP on trusted
loopback or the isolated demo networks; use an encrypted tunnel between hosts.

JSON bodies are limited to 16 KiB (413). Invalid fields return 422. IDs for
workers and namespaces use 1–64 ASCII letters, digits, `.`, `_` or `-`.
Sum accepts 1–1,000 integers within ±1,000,000. Delay and `timeout_ms` each
allow 1–60,000 ms. Total attempts range from 1 to 10.

## Execution and failure semantics

- A FIFO claim moves Pending to Running, increments attempts and sets a lease
  of `timeout_ms + grace` from claim. The worker enforces its own execution
  timeout. A report must match the running owner and token and arrive before
  expiry. Stale or duplicate completions return 409.
- Timeout and lease expiry retry while budget remains. After attempt `n`,
  backoff is `min(500 × 2^(n−1), 8000)` ms. Pending retries retain
  `last_failure` and wait for `retry_at_ms`. Overflow is permanent. Exhausted
  tasks stay Failed. The scheduler processes up to 32 due entries per pass.
- **Bounded, at-least-once-style recovery:** a lost report can cause duplicate
  execution. A claim can consume an attempt before work begins. Success and
  exactly-once execution are not guaranteed. Workers are trusted to compute
  results honestly.
- Workers send a heartbeat independently of execution, waiting two seconds
  between requests with a two-second request timeout. The coordinator keeps
  up to 256 IDs in memory, marks them stale at 10 seconds and discards them
  at 60 seconds on access. Workers re-register after restart. A pulse means
  recent contact only; it never extends a lease, consumes an attempt or proves
  completion. Task history can outlive presence.
- Each store retains up to 1,024 tasks including terminal records. Full
  capacity returns 503. There is no automatic task deletion. Use a fresh
  namespace for a new dataset. Memory state disappears on restart. Redis
  uses server time, a ready list, a task hash and a sorted deadline set.
  The demo uses `appendonly yes`, `appendfsync always` and no eviction.
  Redis replays its append-only file on startup; durability depends on
  storage and volume retention. This single-node setup has no failover.
- Visible dashboard tabs poll about once per second, back off on errors and
  retain a stale snapshot. Countdown estimates depend on local clock accuracy;
  short transitions can occur between polls.

## Verification

From the root, use a **dedicated disposable** Redis for integration tests.
The following separate test instance binds only host loopback. It is unrelated
to the private release stack. Reserve ports 16391 and 18081 first.

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --workspace --locked
(cd dashboard && npm ci && npm test && npm run build)
test_redis=$(podman run -d --network host -v /data \
  docker.io/library/redis@sha256:7f7d30b7fdd09467bac58198a1f166dd69789d348d4fe859cccb20e0cf287fbe \
  redis-server --bind 127.0.0.1 --port 16391 --save '')
REDRUST_TEST_REDIS_URL=redis://127.0.0.1:16391/ cargo test --locked -p redrust-coordinator -- --ignored
REDRUST_PORT=18081 REDRUST_STORAGE=redis REDRUST_NAMESPACE=releasebrowser \
  REDRUST_REDIS_URL=redis://127.0.0.1:16391/ REDRUST_LEASE_GRACE_MS=500 target/debug/redrust-coordinator
```

For optional browser checks set `CHROME_BIN` to an existing Chrome/Chromium
executable. Use a second terminal, no external workers or unfinished jobs:

```bash
export CHROME_BIN=/absolute/path/to/chrome
(cd dashboard && REDRUST_PORT=18081 npm run test:browser)
```

Stop the test coordinator with Ctrl+C and run `podman rm -fv "$test_redis"`
in its original shell. For the **idle container demo only**, run
`(cd dashboard && node tests/stack.mjs)` with `CHROME_BIN` set. It submits
two tasks, kills one worker, restarts the coordinator, restores the worker
and restarts Redis. It leaves completed tasks and ignored local screenshots.

The GitHub Actions workflow runs Rust and frontend checks on pushes and pull
requests with a separate Redis service. Browser and Podman demos are local.

## Source map

| Location | Role |
|---|---|
| `crates/redrust-core/src/lib.rs` | Payload bounds and lifecycle |
| `crates/redrust-protocol/src/{lib,worker_config}.rs` | DTOs and Rust process configuration |
| `crates/redrust-coordinator/src/{main,lib,presence}.rs` | Listeners, routes, scheduler, auth and registry |
| `crates/redrust-coordinator/src/storage.rs`, `storage/{persistent.rs,update.lua}` | Memory and atomic Redis operations |
| `crates/redrust-worker/src/lib.rs`, `src/bin/network-worker.rs` | Executor and polling worker |
| `dashboard/src/`, `dashboard/tests/` | React pages, API, polling and tests |
| `Containerfile`, `scripts/stack.sh`, `.github/workflows/ci.yml` | Packaging, lifecycle and CI |
| `demo-phase3.sh`, `demo-phase4.py`, `demo-phase5.py`, `demo_support.py` | Earlier standalone demos; reserve their default ports before use |
