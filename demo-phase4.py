"""Check persistence, availability and two-worker execution."""
from contextlib import ExitStack
from demo_support import (BASE, NAME, api, coordinator, isolated_demo, podman,
                          process, redis, redis_ready, submit, wait_for)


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
            assert {tasks[i]["worker_id"] for i in (delay, total)} == {"alpha", "beta"}
            for task_id, result in [
                (done, {"type": "sum", "total": 42}),
                (delay, {"type": "delay", "milliseconds": 2000}),
                (timeout, {"type": "failed", "reason": "timed_out"}),
                (total, {"type": "sum", "total": 42}),
            ]:
                task = tasks[task_id]
                assert task["result"] == result and task["attempts"] == (2 if task_id == timeout else 1)
                assert task["status"] == ("Failed" if result["type"] == "failed" else "Succeeded")
            print("All four typed results verified; timeout exhausted two attempts", flush=True)


if __name__ == "__main__":
    isolated_demo(run)
