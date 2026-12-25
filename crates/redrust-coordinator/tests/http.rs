use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use redrust_coordinator::{app, redis_app};
use serde_json::{Value, json};
use tower::ServiceExt;

async fn call(app: &Router, path: &str, body: Value, expected: u16) -> Value {
    let request = Request::builder()
        .method(if body.is_null() { "GET" } else { "POST" })
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
    assert_eq!(status, expected, "{path}: {bytes:?}");
    if status == 204 {
        assert!(bytes.is_empty());
        return Value::Null;
    }
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    if status >= 400 {
        assert!(value["error"].is_string());
    }
    value
}

fn sum() -> Value {
    json!({"payload":{"type":"sum","values":[-1,4]},"timeout_ms":500,"max_attempts":2})
}

#[tokio::test]
async fn validates_before_queueing() {
    let app = app();
    for (key, invalid) in [
        ("payload", json!({"type":"sum","values":[]})),
        ("payload", json!({"type":"delay","milliseconds":60001})),
        ("payload", json!({"type":"shell","command":"anything"})),
        ("payload", json!({"type":"sum","values":[1],"extra":true})),
        ("timeout_ms", json!(0)),
        ("timeout_ms", json!(60001)),
        ("max_attempts", json!(0)),
        ("max_attempts", json!(11)),
    ] {
        let mut input = sum();
        input[key] = invalid;
        call(&app, "/tasks", input, 422).await;
    }
    call(&app, "/tasks", json!({"payload":"x".repeat(16384)}), 413).await;
    call(
        &app,
        "/workers/claim",
        json!({"worker_id":"x".repeat(65)}),
        422,
    )
    .await;
    call(&app, "/workers/claim", json!({"worker_id":"w"}), 204).await;
    assert_eq!(call(&app, "/tasks", Value::Null, 200).await, json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn racing_workers_share_one_attempt() {
    race(app()).await;
}

async fn race(app: Router) {
    let task = call(&app, "/tasks", sum(), 201).await;
    let mut workers = tokio::task::JoinSet::new();
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(16));
    for i in 0..16 {
        let router = app.clone();
        let barrier = barrier.clone();
        workers.spawn(async move {
            let request = Request::post("/workers/claim")
                .header("content-type", "application/json")
                .body(Body::from(json!({"worker_id":format!("w{i}")}).to_string()))
                .unwrap();
            barrier.wait().await;
            router.oneshot(request).await.unwrap().status().as_u16()
        });
    }
    let mut assigned = 0;
    while let Some(result) = workers.join_next().await {
        match result.unwrap() {
            200 => assigned += 1,
            204 => (),
            status => panic!("unexpected status {status}"),
        }
    }
    assert_eq!(assigned, 1);
    let tasks = call(&app, "/tasks", Value::Null, 200).await;
    assert_eq!(tasks[0]["id"], task["id"]);
    assert_eq!(tasks[0]["attempts"], 1);
    assert_eq!(tasks[0]["status"], "Running");
}

#[tokio::test]
async fn fifo_and_authenticated_completion() {
    lifecycle(app()).await;
}

async fn lifecycle(app: Router) {
    let first = call(&app, "/tasks", sum(), 201).await;
    let second = call(
        &app,
        "/tasks",
        json!({"payload":{"type":"delay","milliseconds":100},"timeout_ms":1,"max_attempts":3}),
        201,
    )
    .await;
    let a = call(&app, "/workers/claim", json!({"worker_id":"a"}), 200).await;
    let b = call(&app, "/workers/claim", json!({"worker_id":"b"}), 200).await;
    assert_eq!(a["id"], first["id"]);
    assert_eq!(b["id"], second["id"]);
    assert_ne!(a["claim_token"], b["claim_token"]);
    let path = format!("/tasks/{}", a["id"].as_str().unwrap());
    let complete = format!("{path}/complete");
    let before = call(&app, &path, Value::Null, 200).await;
    assert!(before.get("claim_token").is_none());
    let report =
        json!({"worker_id":"a","claim_token":a["claim_token"],"outcome":{"type":"sum","total":3}});
    for (field, bad, status) in [
        ("worker_id", json!("b"), 409),
        ("claim_token", b["claim_token"].clone(), 409),
        ("outcome", json!({"type":"delay","milliseconds":100}), 422),
        ("outcome", json!({"type":"sum"}), 422),
        (
            "outcome",
            json!({"type":"failed","reason":"lease_expired"}),
            422,
        ),
        ("attempts", json!(7), 422),
    ] {
        let mut invalid = report.clone();
        invalid[field] = bad;
        call(&app, &complete, invalid, status).await;
        assert_eq!(call(&app, &path, Value::Null, 200).await, before);
    }
    let done = call(&app, &complete, report.clone(), 200).await;
    assert_eq!(done["status"], "Succeeded");
    assert_eq!(done["result"], report["outcome"]);
    assert_eq!(done["attempts"], 1);
    call(&app, &complete, report, 409).await;
    assert_eq!(call(&app, &path, Value::Null, 200).await, done);
    let failed = call(&app,&format!("/tasks/{}/complete",b["id"].as_str().unwrap()),
        json!({"worker_id":"b","claim_token":b["claim_token"],"outcome":{"type":"failed","reason":"timed_out"}}),200).await;
    assert_eq!(failed["status"], "Pending");
    assert_eq!(failed["last_failure"], "timed_out");
    assert!(failed["retry_at_ms"].is_number());
    assert_eq!(failed["attempts"], 1);
    call(&app, "/workers/claim", json!({"worker_id":"b"}), 204).await;
}

fn isolated() -> (Router, String, String) {
    let url = std::env::var("REDRUST_TEST_REDIS_URL").expect("provide an isolated test Redis URL");
    let namespace = format!("test-{}", uuid::Uuid::new_v4());
    (redis_app(&url, &namespace).unwrap(), url, namespace)
}

#[tokio::test]
async fn redis_unavailable_does_not_fall_back() {
    let app = redis_app("redis://127.0.0.1:0/", "offline").unwrap();
    for path in ["/health", "/tasks", "/tasks/unknown"] {
        call(&app, path, Value::Null, 503).await;
    }
    call(&app, "/tasks", sum(), 503).await;
    call(&app, "/workers/claim", json!({"worker_id":"w"}), 503).await;
    call(
        &app,
        "/tasks/unknown/complete",
        json!({"worker_id":"w","claim_token":"t","outcome":{"type":"sum","total":3}}),
        503,
    )
    .await;
    assert!(redis_app("redis://example.org", "test").is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires REDRUST_TEST_REDIS_URL"]
async fn redis_racing_workers_share_one_attempt() {
    race(isolated().0).await;
}

#[tokio::test]
#[ignore = "requires REDRUST_TEST_REDIS_URL"]
async fn redis_fifo_and_authenticated_completion() {
    lifecycle(isolated().0).await;
}

#[tokio::test]
#[ignore = "requires REDRUST_TEST_REDIS_URL"]
async fn redis_capacity_is_atomic() {
    let (app, url, ns) = isolated();
    for _ in 0..1023 {
        call(&app, "/tasks", sum(), 201).await;
    }
    let submit = || {
        let req = Request::post("/tasks")
            .header("content-type", "application/json")
            .body(Body::from(sum().to_string()))
            .unwrap();
        app.clone().oneshot(req)
    };
    let (a, b) = tokio::join!(submit(), submit());
    let mut codes = [a.unwrap().status().as_u16(), b.unwrap().status().as_u16()];
    codes.sort();
    assert_eq!(codes, [201, 503]);
    call(&app, "/tasks", sum(), 503).await;
    let mut conn = redis::Client::open(url)
        .unwrap()
        .get_multiplexed_async_connection()
        .await
        .unwrap();
    let sizes: (usize, usize) = redis::pipe()
        .hlen(format!("redrust:{ns}:tasks"))
        .llen(format!("redrust:{ns}:pending"))
        .query_async(&mut conn)
        .await
        .unwrap();
    assert_eq!(sizes, (1024, 1024));
}

#[tokio::test]
#[ignore = "requires REDRUST_TEST_REDIS_URL"]
async fn redis_rejects_corrupt_state_before_writing() {
    use redis::AsyncCommands;
    let (app, url, ns) = isolated();
    let mut conn = redis::Client::open(url)
        .unwrap()
        .get_multiplexed_async_connection()
        .await
        .unwrap();
    let queue = format!("redrust:{ns}:pending");
    let hash = format!("redrust:{ns}:tasks");
    let _: () = conn.set(&queue, "wrong type").await.unwrap();
    call(&app, "/tasks", sum(), 503).await;
    assert_eq!(conn.hlen::<_, usize>(&hash).await.unwrap(), 0);
    let _: () = conn.del(&queue).await.unwrap();
    let task = call(&app, "/tasks", sum(), 201).await;
    let id = task["id"].as_str().unwrap();
    let raw: String = conn.hget(&hash, id).await.unwrap();
    for (field, value) in [
        ("attempts", json!(1)),
        ("timeout_ms", json!(0)),
        ("max_attempts", json!(11)),
        ("status", json!("Succeeded")),
    ] {
        let mut broken: Value = serde_json::from_str(&raw).unwrap();
        broken["view"][field] = value;
        let _: () = conn.hset(&hash, id, broken.to_string()).await.unwrap();
        call(&app, "/workers/claim", json!({"worker_id":"w"}), 503).await;
        assert_eq!(conn.lindex::<_, String>(&queue, 0).await.unwrap(), id);
        assert_eq!(
            conn.hget::<_, _, String>(&hash, id).await.unwrap(),
            broken.to_string()
        );
    }
}

#[tokio::test]
#[ignore = "requires REDRUST_TEST_REDIS_URL"]
async fn redis_preserves_running_claim_and_serializes_completions() {
    let (app, url, ns) = isolated();
    let task = call(&app, "/tasks", sum(), 201).await;
    let claim = call(&app, "/workers/claim", json!({"worker_id":"w"}), 200).await;
    let other = redis_app(&url, &ns).unwrap();
    let path = format!("/tasks/{}", task["id"].as_str().unwrap());
    assert_eq!(
        call(&other, &path, Value::Null, 200).await["status"],
        "Running"
    );
    let report = json!({"worker_id":"w","claim_token":claim["claim_token"],"outcome":{"type":"sum","total":3}});
    let finish = |router: Router| {
        router.oneshot(
            Request::post(format!("{path}/complete"))
                .header("content-type", "application/json")
                .body(Body::from(report.to_string()))
                .unwrap(),
        )
    };
    let (a, b) = tokio::join!(finish(app), finish(other.clone()));
    let mut codes = [a.unwrap().status().as_u16(), b.unwrap().status().as_u16()];
    codes.sort();
    assert_eq!(codes, [200, 409]);
    let done = call(&other, &path, Value::Null, 200).await;
    assert_eq!(done["attempts"], 1);
    assert_eq!(done["result"], report["outcome"]);
}

#[tokio::test]
#[ignore = "requires REDRUST_TEST_REDIS_URL"]
async fn redis_retry_deadline_survives_router_restart() {
    let (app, url, ns) = isolated();
    let task = call(&app, "/tasks", sum(), 201).await;
    let path = format!("/tasks/{}", task["id"].as_str().unwrap());
    let a = call(&app, "/workers/claim", json!({"worker_id":"a"}), 200).await;
    let failure = json!({"worker_id":"a","claim_token":a["claim_token"],"outcome":{"type":"failed","reason":"timed_out"}});
    let pending = call(&app, &format!("{path}/complete"), failure.clone(), 200).await;
    assert!(pending["retry_at_ms"].is_number());
    drop(app);
    let restarted = redis_app(&url, &ns).unwrap();
    assert_eq!(call(&restarted, &path, Value::Null, 200).await, pending);
    call(&restarted, "/workers/claim", json!({"worker_id":"b"}), 204).await;
    tokio::time::sleep(std::time::Duration::from_millis(850)).await;
    let b = call(&restarted, "/workers/claim", json!({"worker_id":"b"}), 200).await;
    assert_eq!(b["id"], task["id"]);
    call(&restarted, &format!("{path}/complete"), failure, 409).await;
    let exhausted = call(&restarted,&format!("{path}/complete"),json!({"worker_id":"b","claim_token":b["claim_token"],"outcome":{"type":"failed","reason":"timed_out"}}),200).await;
    assert_eq!(exhausted["status"], "Failed");
    assert_eq!(exhausted["attempts"], 2);
    assert_eq!(exhausted["retry_at_ms"], Value::Null);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires REDRUST_TEST_REDIS_URL"]
async fn redis_competing_schedulers_recover_running_once() {
    let (app, url, ns) = isolated();
    let task = call(&app, "/tasks", sum(), 201).await;
    let path = format!("/tasks/{}", task["id"].as_str().unwrap());
    let old = call(&app, "/workers/claim", json!({"worker_id":"same"}), 200).await;
    let running = call(&app, &path, Value::Null, 200).await;
    drop(app);
    // Let Redis time pass the deadline with no live coordinator.
    tokio::time::sleep(std::time::Duration::from_millis(2600)).await;
    let routers: Vec<_> = (0..4).map(|_| redis_app(&url, &ns).unwrap()).collect();
    let stale = json!({"worker_id":"same","claim_token":old["claim_token"],"outcome":{"type":"sum","total":3}});
    call(&routers[0], &format!("{path}/complete"), stale.clone(), 409).await;
    assert_eq!(call(&routers[0], &path, Value::Null, 200).await, running);
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
    let pending = call(&routers[0], &path, Value::Null, 200).await;
    assert_eq!(pending["last_failure"], "lease_expired");
    assert_eq!(pending["attempts"], 1);
    assert_eq!(pending["retry_at_ms"], Value::Null);
    let mut workers = tokio::task::JoinSet::new();
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(16));
    for i in 0..16 {
        let app = routers[i % 4].clone();
        let gate = barrier.clone();
        workers.spawn(async move {
            gate.wait().await;
            let req = Request::post("/workers/claim")
                .header("content-type", "application/json")
                .body(Body::from(json!({"worker_id":"same"}).to_string()))
                .unwrap();
            app.oneshot(req).await.unwrap()
        });
    }
    let mut winner = None;
    while let Some(response) = workers.join_next().await {
        let response = response.unwrap();
        if response.status() == 204 {
            continue;
        }
        assert_eq!(response.status(), 200);
        assert!(winner.is_none());
        winner = Some(
            serde_json::from_slice::<Value>(&to_bytes(response.into_body(), 16384).await.unwrap())
                .unwrap(),
        );
    }
    let new = winner.unwrap();
    assert_eq!(new["id"], old["id"]);
    assert_ne!(new["claim_token"], old["claim_token"]);
    call(&routers[1], &format!("{path}/complete"), stale, 409).await;
    let done = call(&routers[2],&format!("{path}/complete"),json!({"worker_id":"same","claim_token":new["claim_token"],"outcome":{"type":"sum","total":3}}),200).await;
    assert_eq!(done["attempts"], 2);
    assert_eq!(done["status"], "Succeeded");
}
