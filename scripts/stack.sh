#!/usr/bin/env bash
# Rootless local release stack. Never adopt an unlabelled resource.
set -euo pipefail
cd "$(dirname "$0")/.."
prefix=redrust-v1
label=io.redrust.stack
redis=docker.io/library/redis@sha256:7f7d30b7fdd09467bac58198a1f166dd69789d348d4fe859cccb20e0cf287fbe
coordinator=localhost/redrust-coordinator:1.0.0
worker=localhost/redrust-worker:1.0.0
common=(--label "$label=v1" --cap-drop all --security-opt no-new-privileges --read-only)
private=(--env REDRUST_NETWORK=private --secret "$prefix-worker,uid=10001,gid=10001,mode=0400"
         --env "REDRUST_WORKER_TOKEN_FILE=/run/secrets/$prefix-worker")

die() { echo "$*" >&2; exit 1; }
[[ $(podman info --format '{{.Host.Security.Rootless}}') == true ]] || die 'Run with rootless Podman'

owned() {
  local kind=$1 name=$2 field=.Labels
  case "$kind" in
    container) field=.Config.Labels ;;
    secret) field=.Spec.Labels ;;
  esac
  [[ $(podman "$kind" inspect --format "{{index $field \"$label\"}}" "$name") == v1 ]] ||
    die "Refusing unrelated $kind $name"
}

network() {
  local name="$prefix-$1" subnet=$2
  shift 2
  if podman network exists "$name"; then
    owned network "$name"
    [[ $(podman network inspect --format '{{.Internal}}' "$name") == true ]] ||
      die "Expected internal network: $name"
  else
    podman network create --label "$label=v1" --subnet "$subnet" "$@" "$name"
  fi
}

build() {
  podman build --quiet --layers --target worker -t "$worker" .
  podman build --quiet --layers --target coordinator -t "$coordinator" .
}

stop() {
  for role in alpha beta coordinator redis; do
    local name="$prefix-$role"
    if podman container exists "$name"; then
      owned container "$name"
      podman stop -t 90 "$name"
      podman rm "$name"
    fi
  done
}

start() {
  for role in alpha beta coordinator redis; do
    if podman container exists "$prefix-$role"; then
      die "$prefix-$role already exists; inspect it before restarting"
    fi
  done
  podman image exists "$worker" && podman image exists "$coordinator" || die 'Run build first'
  network api 10.89.76.0/24 --internal
  network data 10.89.77.0/24 --internal
  if podman volume exists "$prefix-aof"; then
    owned volume "$prefix-aof"
  else
    podman volume create --label "$label=v1" "$prefix-aof"
  fi
  if podman secret exists "$prefix-worker"; then
    owned secret "$prefix-worker"
  else
    python3 -c 'import secrets; print(secrets.token_hex(32))' |
      podman secret create --label "$label=v1" "$prefix-worker" - >/dev/null
  fi
  podman run -d --name "$prefix-redis" "${common[@]}" --user 999:1000 \
    --network "$prefix-data:ip=10.89.77.11" -v "$prefix-aof:/data:U" \
    "$redis" redis-server --bind 10.89.77.11 --dir /data --save '' \
    --appendonly yes --appendfsync always --maxmemory-policy noeviction
  podman run -d --name "$prefix-coordinator" "${common[@]}" "${private[@]}" \
    --network "$prefix-api:ip=10.89.76.10" \
    --network "$prefix-data:ip=10.89.77.10" -p 127.0.0.1:18080:8080 "$coordinator"
  curl --noproxy '*' -fsS --retry 8 --retry-delay 1 --retry-all-errors --max-time 4 \
    http://127.0.0.1:18080/health
  echo
  for id in alpha beta; do
    podman run -d --name "$prefix-$id" "${common[@]}" "${private[@]}" \
      --network "$prefix-api" "$worker" --coordinator http://10.89.76.10:8080 --worker-id "$id"
  done
  python3 - <<'PY'
import json, time, urllib.request
client = urllib.request.build_opener(urllib.request.ProxyHandler({}))
for _ in range(20):
    with client.open('http://127.0.0.1:18080/workers', timeout=3) as response:
        seen = {w['worker_id'] for w in json.load(response) if w['recently_seen']}
    if {'alpha', 'beta'} <= seen:
        break
    time.sleep(0.25)
else:
    raise SystemExit('Missing worker heartbeat; inspect worker logs')
PY
  echo 'REDRUST Control Center: http://127.0.0.1:18080/'
}

case "${1:-}" in
  build) build ;;
  start) start ;;
  stop) stop ;;
  restart) stop; start ;;
  logs)
    case "${2:-coordinator}" in
      redis|coordinator|alpha|beta) name="$prefix-${2:-coordinator}" ;;
      *) die 'Unknown service' ;;
    esac
    owned container "$name"
    podman logs --tail 100 "$name" ;;
  *) die "Usage: bash scripts/stack.sh build|start|stop|restart|logs [coordinator|redis|alpha|beta]" ;;
esac
