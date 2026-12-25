"""Run from the workspace root. Requires Podman, Python 3 and free ports 8080/16390."""
import json
import os
import signal
import socket
import subprocess
import time
import uuid
from contextlib import ExitStack, contextmanager
from http.client import HTTPConnection


NAME = "redrust-demo-" + uuid.uuid4().hex
URL = "redis://127.0.0.1:16390/"
BASE = "http://127.0.0.1:8080"


def podman(*args):
    return subprocess.check_output(["podman", *args], text=True).strip()


def redis(*args):
    return podman("exec", NAME, "redis-cli", "-p", "16390", *args)


def redis_ready():
    if podman("inspect", "--format", "{{.State.Running}}", NAME) != "true":
        raise RuntimeError("isolated Redis failed to start")
    return redis("PING") == "PONG"


def api(path, data=None, expected=200):
    conn = HTTPConnection("127.0.0.1", 8080, timeout=5)
    try:
        if data is None:
            conn.request("GET", path)
        else:
            conn.request("POST", path, json.dumps(data), {"Content-Type": "application/json"})
        response = conn.getresponse()
        body = json.load(response)
        assert response.status == expected, (path, response.status, body)
        return body
    finally:
        conn.close()


def wait_for(check):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        try:
            if check():
                return
        except ConnectionRefusedError:
            pass
        time.sleep(0.05)
    raise TimeoutError(check)


@contextmanager
def process(binary, *args, env=None):
    with subprocess.Popen(["target/debug/" + binary, *args], env=env) as proc:
        try:
            yield proc
        finally:
            proc.send_signal(signal.SIGINT)
            try:
                proc.wait(timeout=8)
            except subprocess.TimeoutExpired:
                proc.kill()
                raise
            assert proc.returncode == 0, (binary, proc.returncode)


@contextmanager
def coordinator():
    env = dict(os.environ, REDRUST_STORAGE="redis", REDRUST_REDIS_URL=URL,
               REDRUST_NAMESPACE=NAME)
    with process("redrust-coordinator", env=env) as server:
        # Wait for this child to bind before submitting anything.
        wait_for(lambda: server.poll() is None and api("/health")["ready"])
        assert server.poll() is None
        yield


def submit(payload, timeout):
    return api("/tasks", {"payload": payload, "timeout_ms": timeout, "max_attempts": 2}, 201)["id"]


def run():
    assert redis("CONFIG", "GET", "appendonly").splitlines()[-1] == "yes"
    with coordinator():
        assert api("/tasks") == []
        done = submit({"type": "sum", "values": [12, -2, 32]}, 1000)
        claim = api("/workers/claim", {"worker_id": "manual"})
        assert claim["id"] == done
        api(f"/tasks/{done}/complete", {"worker_id": "manual", "claim_token": claim["claim_token"],
                                      "outcome": {"type": "sum", "total": 42}})
        delay = submit({"type": "delay", "milliseconds": 2000}, 5000)
        timeout = submit({"type": "delay", "milliseconds": 3000}, 1000)
        total = submit({"type": "sum", "values": [12, -2, 32]}, 1000)
        before = api("/tasks")
        assert sorted(t["status"] for t in before) == ["Pending"] * 3 + ["Succeeded"]

    with coordinator():
        assert api("/tasks") == before
        print("Coordinator restart: 3 Pending, 1 Succeeded preserved", flush=True)
        podman("stop", NAME)
        for path in ["/health", "/tasks"]:
            assert api(path, expected=503)["error"]
        print("Redis offline: /health and /tasks returned JSON 503", flush=True)
        podman("start", NAME)
        wait_for(redis_ready)
        assert api("/health")["ready"] and api("/tasks") == before
        assert "aof_enabled:1" in redis("INFO", "persistence")
        print("Redis AOF restart: identical tasks", flush=True)

        with ExitStack() as stack:
            for worker in ["alpha", "beta"]:
                proc = stack.enter_context(process("network-worker", "--coordinator", BASE, "--worker-id", worker))
                print(worker, "PID", proc.pid, flush=True)
            wait_for(lambda: all(t["result"] for t in api("/tasks")))
            tasks = {t["id"]: t for t in api("/tasks")}
            assert {tasks[i]["worker_id"] for i in (delay, timeout)} == {"alpha", "beta"}
            assert tasks[total]["worker_id"] in {"alpha", "beta"}
            for task_id, result in [
                (done, {"type": "sum", "total": 42}),
                (delay, {"type": "delay", "milliseconds": 2000}),
                (timeout, {"type": "failed", "reason": "timed_out"}),
                (total, {"type": "sum", "total": 42}),
            ]:
                task = tasks[task_id]
                assert task["result"] == result and task["attempts"] == 1
                assert task["status"] == ("Failed" if result["type"] == "failed" else "Succeeded")
            print("All four typed results verified, one attempt each", flush=True)


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--workspace"], check=True)
    for port in [8080, 16390]:
        with socket.create_server(("127.0.0.1", port)):
            pass
    container = podman("run", "-d", "--name", NAME, "--network", "host", "-v", "/data",
                       "docker.io/library/redis:7.4-alpine", "redis-server", "--bind", "127.0.0.1",
                       "--port", "16390", "--dir", "/data", "--appendonly", "yes",
                       "--appendfsync", "always", "--save", "")
    try:
        wait_for(redis_ready)
        run()
    finally:
        podman("rm", "-f", "-v", container)
