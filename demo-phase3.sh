#!/usr/bin/env bash
# Run from the workspace root with port 8080 free.
set -euo pipefail
cargo build --workspace
base=http://127.0.0.1:8080
workers=()
target/debug/redrust-coordinator &
server=$!
cleanup() {
    for pid in "${workers[@]}" "$server"; do
        kill -INT "$pid" 2>/dev/null || true
        wait "$pid" || true
    done
}
trap cleanup EXIT

api() {
    curl --noproxy '*' -fsS --max-time 3 "$@"
    echo
}

sleep 0.3
kill -0 "$server"
api "$base/health"
api "$base/tasks" --json '{"payload":{"type":"delay","milliseconds":2000},"timeout_ms":5000,"max_attempts":2}'
api "$base/tasks" --json '{"payload":{"type":"delay","milliseconds":3000},"timeout_ms":1000,"max_attempts":2}'
api "$base/tasks" --json '{"payload":{"type":"sum","values":[12,-2,32]},"timeout_ms":1000,"max_attempts":1}'

target/debug/network-worker --coordinator "$base" --worker-id alpha &
workers+=("$!")
target/debug/network-worker --coordinator "$base" --worker-id beta &
workers+=("$!")
echo "Worker PIDs: ${workers[*]}"
sleep 0.3
api "$base/tasks"
sleep 3.5
api "$base/tasks"
