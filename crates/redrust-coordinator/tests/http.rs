use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use redrust_coordinator::app;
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
    let app = app();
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
    let app = app();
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
    assert_eq!(failed["status"], "Failed");
    assert_eq!(failed["attempts"], 1);
    call(&app, "/workers/claim", json!({"worker_id":"b"}), 204).await;
}
