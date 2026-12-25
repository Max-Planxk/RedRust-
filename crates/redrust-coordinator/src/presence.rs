//! Process-local presence. No task store, attempt or claim token access.
#[cfg(test)]
mod tests;
use super::{Body, Error, Shared, check_worker, error, parse};
use axum::{
    Json,
    extract::{Request, State},
    http::{StatusCode, header::AUTHORIZATION},
    middleware::Next,
    response::Response,
};
use redrust_protocol::{ClaimRequest, WorkerPresence};
use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tokio::time::Instant;

const LIMIT: usize = 256;
const STALE: Duration = Duration::from_secs(10);
const EXPIRE: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Registry(Mutex<BTreeMap<String, (Instant, u64)>>);

impl Registry {
    fn record(&self, id: String) -> Result<(), Error> {
        let mut records = self.0.lock().unwrap();
        records.retain(|_, (at, _)| at.elapsed() < EXPIRE);
        if records.len() >= LIMIT && !records.contains_key(&id) {
            return Err(error(
                StatusCode::SERVICE_UNAVAILABLE,
                "worker registry full",
            ));
        }
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        records.insert(id, (Instant::now(), ms));
        Ok(())
    }

    fn snapshot(&self) -> Vec<WorkerPresence> {
        let mut records = self.0.lock().unwrap();
        records.retain(|_, (at, _)| at.elapsed() < EXPIRE);
        records
            .iter()
            .map(|(id, (at, ms))| WorkerPresence {
                worker_id: id.clone(),
                last_seen_ms: *ms,
                recently_seen: at.elapsed() < STALE,
            })
            .collect()
    }
}

pub(super) async fn list(State(state): State<Shared>) -> Json<Vec<WorkerPresence>> {
    Json(state.presence.snapshot())
}

pub(super) async fn heartbeat(
    State(state): State<Shared>,
    body: Body<ClaimRequest>,
) -> Result<StatusCode, Error> {
    let request = parse(body)?;
    check_worker(&request.worker_id)?;
    state.presence.record(request.worker_id)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn authorize(
    State(state): State<Shared>,
    req: Request,
    next: Next,
) -> Result<Response, Error> {
    if let Some(expected) = &state.worker_token {
        let mut headers = req.headers().get_all(AUTHORIZATION).iter();
        let provided = headers
            .next()
            .and_then(|v| v.as_bytes().strip_prefix(b"Bearer "));
        if headers.next().is_some()
            || !provided.is_some_and(|v| bool::from(expected.as_bytes().ct_eq(v)))
        {
            return Err(error(
                StatusCode::UNAUTHORIZED,
                "worker authorization required",
            ));
        }
    }
    Ok(next.run(req).await)
}
