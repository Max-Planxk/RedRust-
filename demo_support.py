"""Run from the workspace root. Requires Podman, Python 3 and free ports 8080/16390."""
import json
import os
import signal
import socket
import subprocess
import time
import uuid
from contextlib import contextmanager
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
def coordinator(grace=2000):
    env = dict(os.environ, REDRUST_STORAGE="redis", REDRUST_REDIS_URL=URL,
               REDRUST_NAMESPACE=NAME, REDRUST_LEASE_GRACE_MS=str(grace))
    with process("redrust-coordinator", env=env) as server:
        # Wait for this child to bind before submitting anything.
        wait_for(lambda: server.poll() is None and api("/health")["ready"])
        assert server.poll() is None
        yield


def submit(payload, timeout):
    return api("/tasks", {"payload": payload, "timeout_ms": timeout, "max_attempts": 2}, 201)["id"]


def isolated_demo(scenario):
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
        scenario()
    finally:
        podman("rm", "-f", "-v", container)
