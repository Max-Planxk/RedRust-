"""Exercise real worker death, AOF restart, fencing and retry exhaustion."""
import json
import subprocess
from demo_support import (BASE, NAME, api, coordinator, isolated_demo, podman,
                          process, redis, redis_ready, submit, wait_for)


def restart_with_deadline(task, deadline):
    # Coordinator is stopped. Only the isolated demo harness inspects Redis.
    key = f"redrust:{NAME}:deadlines"
    assert int(redis("ZSCORE", key, task)) == deadline
    podman("stop", NAME)
    podman("start", NAME)
    wait_for(redis_ready)
    assert "aof_enabled:1" in redis("INFO", "persistence")
    assert int(redis("ZSCORE", key, task)) == deadline


def run():
    with coordinator(grace=500):
        task = submit({"type": "delay", "milliseconds": 1500}, 3000)
        path = f"/tasks/{task}"
        with subprocess.Popen(["target/debug/network-worker", "--coordinator", BASE,
                               "--worker-id", "alpha"]) as alpha:
            try:
                wait_for(lambda: api(path)["worker_id"] == "alpha")
                running = api(path)
                assert running["attempts"] == 1 and running["status"] == "Running"
            finally:
                alpha.kill()
                alpha.wait()
            print("alpha killed during attempt 1", flush=True)
        # Capture alpha's original token privately to simulate a late report.
        record = json.loads(redis("HGET", f"redrust:{NAME}:tasks", task))
        assert record["claim_token"]
        stale = {"worker_id": "alpha", "claim_token": record["claim_token"],
                 "outcome": {"type": "delay", "milliseconds": 1500}}

    restart_with_deadline(task, running["lease_expires_at_ms"])
    with coordinator(grace=500):
        assert api(path) == running
        print("Running lease survived coordinator and Redis AOF restart", flush=True)
        wait_for(lambda: api(path)["retry_at_ms"] is not None)
        pending = api(path)
        assert pending["last_failure"] == "lease_expired"
        assert pending["worker_id"] is None and pending["attempts"] == 1
        print("lease_expired: Pending, attempt count still 1", flush=True)

    restart_with_deadline(task, pending["retry_at_ms"])
    with coordinator(grace=500):
        wait_for(lambda: api(path)["retry_at_ms"] is None)
        assert redis("LRANGE", f"redrust:{NAME}:pending", "0", "-1") == task
        print("Retry deadline survived AOF restart; one ready FIFO entry", flush=True)
        with process("network-worker", "--coordinator", BASE, "--worker-id", "beta"):
            wait_for(lambda: api(path)["worker_id"] == "beta")
            assert api(path)["attempts"] == 2
            api(path + "/complete", stale, 409)
            wait_for(lambda: api(path)["status"] == "Succeeded")
            done = api(path)
            assert done["result"] == stale["outcome"] and done["attempts"] == 2
            api(path + "/complete", stale, 409)
            assert api(path) == done
            print("beta succeeded on attempt 2; stale alpha reports rejected (409)", flush=True)
            timeout = submit({"type": "delay", "milliseconds": 1000}, 100)
            wait_for(lambda: api(f"/tasks/{timeout}")["status"] == "Failed")
            failed = api(f"/tasks/{timeout}")
            assert failed["attempts"] == 2 and failed["retry_at_ms"] is None
            assert failed["result"] == {"type": "failed", "reason": "timed_out"}
            assert redis("ZCARD", f"redrust:{NAME}:deadlines") == "0"
            print("timed_out: Failed after 2 attempts; no remaining deadlines", flush=True)


if __name__ == "__main__":
    isolated_demo(run)
