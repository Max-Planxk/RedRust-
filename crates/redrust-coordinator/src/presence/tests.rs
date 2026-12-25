use super::*;
use crate::{router, storage::Backend};
use axum::{
    Router,
    body::{Body, to_bytes},
};
use serde_json::{Value, json};
use tower::ServiceExt;

#[tokio::test(start_paused = true)]
async fn stale_expired_and_reregistered() {
    let registry = Registry::default();
    registry.record("alpha".into()).unwrap();
    let initial = registry.snapshot();
    assert!(initial[0].recently_seen && initial[0].last_seen_ms > 0);
    tokio::time::advance(STALE).await;
    assert!(!registry.snapshot()[0].recently_seen);
    registry.record("alpha".into()).unwrap();
    assert!(registry.snapshot()[0].recently_seen);
    tokio::time::advance(EXPIRE).await;
    assert!(registry.snapshot().is_empty());
}

#[tokio::test(start_paused = true)]
async fn capacity_allows_refresh_and_reclaims_expired_slots() {
    let registry = Registry::default();
    for n in 0..LIMIT {
        registry.record(n.to_string()).unwrap();
    }
    assert_eq!(
        registry.record("extra".into()).unwrap_err().0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    registry.record("0".into()).unwrap();
    tokio::time::advance(EXPIRE).await;
    registry.record("extra".into()).unwrap();
    assert_eq!(registry.snapshot().len(), 1);
}

async fn call(app: &Router, path: &str, body: Value, auth: Option<&str>, status: u16) -> Value {
    let mut builder = Request::builder()
        .uri(path)
        .method(if body.is_null() { "GET" } else { "POST" })
        .header("content-type", "application/json");
    if let Some(token) = auth {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"))
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), status);
    let bytes = to_bytes(response.into_body(), 16384).await.unwrap();
    if let Some(secret) = auth {
        assert!(!String::from_utf8_lossy(&bytes).contains(secret));
    }
    if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    }
}

#[tokio::test(start_paused = true)]
async fn auth_precedes_mutation_and_pulses_never_renew_leases() {
    let secret = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let app = router(Backend::default(), 1000, Some(secret.clone()));
    let auth = Some(secret.as_str());
    let input = json!({"payload":{"type":"sum","values":[42]},"timeout_ms":3000,"max_attempts":1});
    let task = call(&app, "/tasks", input, None, 201).await;
    let path = format!("/tasks/{}", task["id"].as_str().unwrap());
    let worker = json!({"worker_id":"alpha"});
    for bad in [None, Some("invalid")] {
        for route in ["/workers/heartbeat", "/workers/claim"] {
            call(&app, route, worker.clone(), bad, 401).await;
        }
    }
    assert_eq!(
        call(&app, "/workers", Value::Null, None, 200).await,
        json!([])
    );
    assert_eq!(call(&app, &path, Value::Null, None, 200).await, task);
    call(
        &app,
        "/workers/heartbeat",
        json!({"worker_id":"!"}),
        auth,
        422,
    )
    .await;
    let claim = call(&app, "/workers/claim", worker.clone(), auth, 200).await;
    let before = call(&app, &path, Value::Null, None, 200).await;
    tokio::time::advance(Duration::from_secs(2)).await;
    call(&app, "/workers/heartbeat", worker, auth, 204).await;
    let report = json!({"worker_id":"alpha","claim_token":claim["claim_token"],"outcome":{"type":"sum","total":42}});
    for bad in [None, Some("invalid")] {
        call(&app, &format!("{path}/complete"), report.clone(), bad, 401).await;
    }
    let after = call(&app, &path, Value::Null, None, 200).await;
    assert_eq!(before, after);
    let presence = call(&app, "/workers", Value::Null, None, 200).await;
    assert_eq!(presence[0]["worker_id"], "alpha");
    assert_eq!(presence[0]["recently_seen"], true);
    for view in [
        presence,
        after,
        call(&app, "/tasks", Value::Null, None, 200).await,
    ] {
        assert!(!view.to_string().contains(&secret));
        assert!(
            !view
                .to_string()
                .contains(claim["claim_token"].as_str().unwrap())
        );
    }
    let done = call(&app, &format!("{path}/complete"), report.clone(), auth, 200).await;
    assert_eq!(done["attempts"], 1);
    call(&app, &format!("{path}/complete"), report, auth, 409).await;
}
