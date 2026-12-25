use super::*;
use redrust_core::{Task, TaskKind};
use redrust_protocol::{Failure, Outcome, Status};
use tokio::time::{Duration, advance};

async fn store(budget: u8) -> Backend {
    let db = Backend::default();
    let task = Task::new("id".into(), TaskKind::Sum { values: vec![3] }, budget).unwrap();
    db.submit(Entry::new(task, 100)).await.unwrap();
    db
}

async fn claim(db: &Backend) -> Claim {
    db.claim("worker", 100).await.unwrap().unwrap()
}

fn report(claim: &Claim, outcome: Outcome) -> Completion {
    Completion {
        worker_id: "worker".into(),
        claim_token: claim.claim_token.clone(),
        outcome,
    }
}

const OK: Outcome = Outcome::Sum { total: 3 };
const TIMEOUT: Outcome = Outcome::Failed {
    reason: Failure::TimedOut,
};

#[tokio::test]
#[ignore = "requires REDRUST_TEST_REDIS_URL"]
async fn redis_expiry_races_completion_and_another_scan() {
    let url = std::env::var("REDRUST_TEST_REDIS_URL").unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let db = Backend::redis(&url, &format!("test-{id}")).unwrap();
    let task = Task::new(id.clone(), TaskKind::Sum { values: vec![3] }, 1).unwrap();
    db.submit(Entry::new(task, 100)).await.unwrap();
    let c = claim(&db).await;
    tokio::time::sleep(Duration::from_millis(230)).await;
    let (a, late, b) = tokio::join!(db.recover(), db.complete(&id, report(&c, OK)), db.recover());
    a.unwrap();
    b.unwrap();
    assert!(matches!(late, Err(Conflict)));
    let failed = db.detail(&id).await.unwrap();
    assert_eq!(failed.attempts, 1);
    assert!(matches!(
        failed.result,
        Some(Outcome::Failed {
            reason: Failure::LeaseExpired
        })
    ));
    assert!(db.claim("worker", 100).await.unwrap().is_none());
}

#[tokio::test(start_paused = true)]
async fn backoff_caps_and_counts_only_claims() {
    let db = store(7).await;
    for (i, delay) in [500, 1000, 2000, 4000, 8000, 8000].into_iter().enumerate() {
        let c = claim(&db).await;
        let start = db.detail("id").await.unwrap().lease_expires_at_ms.unwrap() - 200;
        let pending = db.complete("id", report(&c, TIMEOUT)).await.unwrap();
        assert!(matches!(pending.status, Status::Pending));
        assert_eq!(pending.attempts, i as u8 + 1);
        assert_eq!(pending.retry_at_ms, Some(start + delay));
        assert!(pending.worker_id.is_none() && pending.lease_expires_at_ms.is_none());
        advance(Duration::from_millis(delay - 1)).await;
        db.recover().await.unwrap();
        assert!(db.claim("w", 100).await.unwrap().is_none());
        advance(Duration::from_millis(1)).await;
        db.recover().await.unwrap();
        db.recover().await.unwrap();
    }
    let c = claim(&db).await;
    let done = db.complete("id", report(&c, TIMEOUT)).await.unwrap();
    assert_eq!(done.attempts, 7);
    assert!(matches!(done.status, Status::Failed));
    assert!(done.retry_at_ms.is_none());
    advance(Duration::from_secs(60)).await;
    db.recover().await.unwrap();
    assert!(db.claim("w", 100).await.unwrap().is_none());
}

#[tokio::test(start_paused = true)]
async fn expired_even_before_scan_and_old_token_cannot_win() {
    let db = store(2).await;
    let first = claim(&db).await;
    advance(Duration::from_millis(200)).await;
    assert!(matches!(
        db.complete("id", report(&first, OK)).await,
        Err(Conflict)
    ));
    let (scan, late) = tokio::join!(db.recover(), db.complete("id", report(&first, OK)));
    scan.unwrap();
    assert!(matches!(late, Err(Conflict)));
    let view = db.detail("id").await.unwrap();
    assert!(matches!(view.last_failure, Some(Failure::LeaseExpired)));
    advance(Duration::from_millis(500)).await;
    db.recover().await.unwrap();
    db.recover().await.unwrap();
    let second = claim(&db).await;
    assert_ne!(first.claim_token, second.claim_token);
    assert!(db.claim("w", 100).await.unwrap().is_none());
    assert!(matches!(
        db.complete("id", report(&first, OK)).await,
        Err(Conflict)
    ));
    let done = db.complete("id", report(&second, OK)).await.unwrap();
    assert_eq!(done.attempts, 2);
    assert!(matches!(done.status, Status::Succeeded));
    assert!(matches!(
        db.complete("id", report(&first, TIMEOUT)).await,
        Err(Conflict)
    ));
    advance(Duration::from_secs(30)).await;
    db.recover().await.unwrap();
    assert!(db.claim("w", 100).await.unwrap().is_none());
}

#[tokio::test(start_paused = true)]
async fn completion_before_deadline_survives_recovery() {
    let db = store(2).await;
    let c = claim(&db).await;
    advance(Duration::from_millis(199)).await;
    let (done, scan) = tokio::join!(db.complete("id", report(&c, OK)), db.recover());
    scan.unwrap();
    assert!(matches!(done.unwrap().status, Status::Succeeded));
    advance(Duration::from_secs(1)).await;
    db.recover().await.unwrap();
    assert!(db.claim("w", 100).await.unwrap().is_none());
}

#[tokio::test(start_paused = true)]
async fn permanent_failure_and_internal_reason() {
    let db = store(2).await;
    let c = claim(&db).await;
    let forged = report(
        &c,
        Outcome::Failed {
            reason: Failure::LeaseExpired,
        },
    );
    assert!(matches!(db.complete("id", forged).await, Err(Invalid)));
    let overflow = report(
        &c,
        Outcome::Failed {
            reason: Failure::SumOverflow,
        },
    );
    let done = db.complete("id", overflow).await.unwrap();
    assert!(matches!(done.status, Status::Failed));
    assert_eq!(done.attempts, 1);
    assert!(done.retry_at_ms.is_none());
    advance(Duration::from_secs(60)).await;
    db.recover().await.unwrap();
    assert!(db.claim("w", 100).await.unwrap().is_none());
}

#[tokio::test(start_paused = true)]
async fn recovery_batch_is_bounded_and_expiry_can_exhaust_budget() {
    let db = Backend::default();
    for n in 0..=BATCH {
        let task = Task::new(n.to_string(), TaskKind::Delay { milliseconds: 10 }, 1).unwrap();
        db.submit(Entry::new(task, 100)).await.unwrap();
        claim(&db).await;
    }
    advance(Duration::from_millis(200)).await;
    db.recover().await.unwrap();
    assert_eq!(
        db.list()
            .await
            .unwrap()
            .iter()
            .filter(|v| matches!(v.status, Status::Failed))
            .count(),
        BATCH
    );
    db.recover().await.unwrap();
    assert!(db.list().await.unwrap().iter().all(|v| matches!(
        v.result,
        Some(Outcome::Failed {
            reason: Failure::LeaseExpired
        })
    )));
}
