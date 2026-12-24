# REDRUST — Phase 1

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

Run from the workspace root with stable Rust (edition 2024):

```sh
cargo fmt
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```
