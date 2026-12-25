//! Phase 3 HTTP contract, shared lifecycle checks and selectable storage.
mod presence;
mod storage;
use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, Path, State,
        rejection::{JsonRejection, PathRejection},
    },
    http::StatusCode,
    routing::{get, post},
};
use redrust_core::{MAX_ABS_VALUE, Task, TaskKind, TaskStatus};
use redrust_protocol::*;
use std::{env, sync::Arc, time::Duration};
use storage::{Backend, StoreError};
use tower_http::services::{ServeDir, ServeFile};
use uuid::Uuid;

const CAPACITY: usize = 1024;
const DEFAULT_GRACE: u64 = 2000;
struct Coordinator {
    store: Backend,
    grace_ms: u64,
    presence: presence::Registry,
    worker_token: Option<String>,
}
type Shared = Arc<Coordinator>;
type Error = (StatusCode, Json<ApiError>);
type Body<T> = Result<Json<T>, JsonRejection>;
type TaskPath = Result<Path<String>, PathRejection>;

fn task_id(path: TaskPath) -> Result<String, Error> {
    path.map(|Path(id)| id)
        .map_err(|e| error(e.status(), "invalid task path"))
}

fn error(status: StatusCode, message: impl Into<String>) -> Error {
    (
        status,
        Json(ApiError {
            error: message.into(),
        }),
    )
}

fn parse<T>(body: Body<T>) -> Result<T, Error> {
    body.map(|Json(value)| value)
        .map_err(|e| error(e.status(), e.body_text()))
}

fn check_worker(id: &str) -> Result<(), Error> {
    if !valid_worker(id) {
        return Err(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "expected worker ID matching [A-Za-z0-9_.-]{1,64}",
        ));
    }
    Ok(())
}

fn storage_error(e: StoreError) -> Error {
    match e {
        StoreError::Missing => error(StatusCode::NOT_FOUND, "unknown task"),
        StoreError::Conflict => error(StatusCode::CONFLICT, "no matching active claim"),
        StoreError::Invalid => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "outcome incompatible with payload",
        ),
        StoreError::Full => error(StatusCode::SERVICE_UNAVAILABLE, "task store full"),
        StoreError::Unavailable => {
            error(StatusCode::SERVICE_UNAVAILABLE, "task storage unavailable")
        }
    }
}

struct Entry {
    task: Task,
    timeout_ms: u64,
    worker_id: Option<String>,
    token: Option<String>,
    result: Option<Outcome>,
    lease_expires_at_ms: Option<u64>,
    retry_at_ms: Option<u64>,
    last_failure: Option<Failure>,
}

fn backoff_ms(attempt: u8) -> u64 {
    (500_u64 << (attempt - 1)).min(8000)
}

impl Entry {
    fn new(task: Task, timeout_ms: u64) -> Self {
        Self {
            task,
            timeout_ms,
            worker_id: None,
            token: None,
            result: None,
            lease_expires_at_ms: None,
            retry_at_ms: None,
            last_failure: None,
        }
    }

    fn view(&self) -> TaskView {
        TaskView {
            id: self.task.id().into(),
            status: self.task.status().into(),
            attempts: self.task.attempts(),
            max_attempts: self.task.max_attempts(),
            timeout_ms: self.timeout_ms,
            worker_id: self.worker_id.clone(),
            result: self.result,
            lease_expires_at_ms: self.lease_expires_at_ms,
            retry_at_ms: self.retry_at_ms,
            last_failure: self.last_failure,
        }
    }

    fn start(&mut self, worker: &str) -> Result<(), StoreError> {
        if self.task.status() != TaskStatus::Pending {
            return Err(StoreError::Unavailable);
        }
        self.task
            .transition_to(TaskStatus::Running)
            .map_err(|_| StoreError::Unavailable)?;
        self.worker_id = Some(worker.into());
        Ok(())
    }

    fn assign(&mut self, worker: &str, now: u64, grace: u64) -> Result<Claim, StoreError> {
        if self.retry_at_ms.is_some() {
            return Err(StoreError::Unavailable);
        }
        let claim_token = Uuid::new_v4().to_string();
        self.start(worker)?;
        self.token = Some(claim_token.clone());
        self.lease_expires_at_ms = Some(now + self.timeout_ms + grace);
        Ok(Claim {
            id: self.task.id().into(),
            payload: self.task.kind().into(),
            timeout_ms: self.timeout_ms,
            claim_token,
        })
    }

    fn finish(&mut self, report: Completion, now: u64) -> Result<(), StoreError> {
        if self.task.status() != TaskStatus::Running
            || self.worker_id.as_ref() != Some(&report.worker_id)
            || self.token.as_ref() != Some(&report.claim_token)
            || self
                .lease_expires_at_ms
                .is_none_or(|deadline| deadline <= now)
        {
            return Err(StoreError::Conflict);
        }
        if matches!(
            report.outcome,
            Outcome::Failed {
                reason: Failure::LeaseExpired
            }
        ) {
            return Err(StoreError::Invalid);
        }
        self.resolve(report.outcome, now)
    }

    fn resolve(&mut self, outcome: Outcome, now: u64) -> Result<(), StoreError> {
        self.apply(outcome)?;
        if let Outcome::Failed { reason } = outcome {
            self.last_failure = Some(reason);
            if !matches!(reason, Failure::SumOverflow)
                && self.task.attempts() < self.task.max_attempts()
            {
                self.task
                    .transition_to(TaskStatus::Pending)
                    .map_err(|_| StoreError::Unavailable)?;
                self.retry_at_ms = Some(now + backoff_ms(self.task.attempts()));
                self.worker_id = None;
                self.result = None;
            }
        }
        Ok(())
    }

    fn expire(&mut self, now: u64) -> Result<(), StoreError> {
        self.resolve(
            Outcome::Failed {
                reason: Failure::LeaseExpired,
            },
            now,
        )
    }

    fn apply(&mut self, outcome: Outcome) -> Result<(), StoreError> {
        // Trust the local worker's computation, but check the result shape and bounds.
        let status = match (self.task.kind(), outcome) {
            (TaskKind::Sum { values }, Outcome::Sum { total })
                if total.unsigned_abs() <= values.len() as u64 * MAX_ABS_VALUE as u64 =>
            {
                TaskStatus::Succeeded
            }
            (
                TaskKind::Delay { milliseconds },
                Outcome::Delay {
                    milliseconds: actual,
                },
            ) if *milliseconds == actual => TaskStatus::Succeeded,
            (
                _,
                Outcome::Failed {
                    reason: Failure::TimedOut | Failure::LeaseExpired,
                },
            )
            | (
                TaskKind::Sum { .. },
                Outcome::Failed {
                    reason: Failure::SumOverflow,
                },
            ) => TaskStatus::Failed,
            _ => {
                return Err(StoreError::Invalid);
            }
        };
        self.task
            .transition_to(status)
            .map_err(|_| StoreError::Unavailable)?;
        self.result = Some(outcome);
        self.token = None;
        self.lease_expires_at_ms = None;
        Ok(())
    }
}

pub fn app() -> Router {
    router(Backend::default(), DEFAULT_GRACE, None)
}

pub fn redis_app(url: &str, namespace: &str) -> Result<Router, &'static str> {
    Ok(router(Backend::redis(url, namespace)?, DEFAULT_GRACE, None))
}

fn setting(name: &str, default: &str) -> Result<String, &'static str> {
    match env::var(name) {
        Ok(value) => Ok(value),
        Err(env::VarError::NotPresent) => Ok(default.into()),
        Err(_) => Err("invalid storage configuration"),
    }
}

pub fn configured_app() -> Result<Router, &'static str> {
    let private = worker_config::private_network()?;
    let token = worker_config::token(private)?;
    let grace = setting("REDRUST_LEASE_GRACE_MS", "2000")?
        .parse::<u64>()
        .ok()
        .filter(|v| (100..=30000).contains(v))
        .ok_or("REDRUST_LEASE_GRACE_MS must be 100..=30000")?;
    let backend = if private {
        if setting("REDRUST_STORAGE", "redis")? != "redis"
            || env::var_os("REDRUST_REDIS_URL").is_some()
        {
            return Err("private mode uses only the dedicated Redis endpoint");
        }
        Backend::private_redis(&setting("REDRUST_NAMESPACE", "release")?)?
    } else {
        match setting("REDRUST_STORAGE", "memory")?.as_str() {
            "memory" => Backend::default(),
            "redis" => Backend::redis(
                &setting("REDRUST_REDIS_URL", "redis://127.0.0.1:6379/")?,
                &setting("REDRUST_NAMESPACE", "local")?,
            )?,
            _ => return Err("REDRUST_STORAGE must be memory or redis"),
        }
    };
    Ok(router(backend, grace, token))
}

fn router(store: Backend, grace_ms: u64, worker_token: Option<String>) -> Router {
    let state = Arc::new(Coordinator {
        store,
        grace_ms,
        worker_token,
        presence: presence::Registry::default(),
    });
    let weak = Arc::downgrade(&state);
    tokio::spawn(async move {
        let mut delay = 100;
        loop {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            let Some(shared) = weak.upgrade() else { break };
            if shared.store.recover().await.is_err() {
                delay = (delay * 2).min(5000);
                eprintln!("Recovery storage error; next scan in {delay} ms");
            } else {
                delay = 100;
            }
        }
    });
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .join("dashboard/dist");
    let protected = Router::new()
        .route("/workers/claim", post(claim))
        .route("/workers/heartbeat", post(presence::heartbeat))
        .route("/tasks/{id}/complete", post(complete))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            presence::authorize,
        ));
    Router::new()
        .merge(protected)
        .route_service("/", ServeFile::new(dist.join("index.html")))
        .nest_service("/assets", ServeDir::new(dist.join("assets")))
        .route("/health", get(health))
        .route("/tasks", post(submit).get(list))
        .route("/tasks/{id}", get(detail))
        .route("/workers", get(presence::list))
        .fallback(async || error(StatusCode::NOT_FOUND, "unknown route"))
        .method_not_allowed_fallback(async || {
            error(StatusCode::METHOD_NOT_ALLOWED, "unsupported method")
        })
        .layer(DefaultBodyLimit::max(16 * 1024))
        .with_state(state)
}

async fn health(State(shared): State<Shared>) -> Result<Json<Health>, Error> {
    shared.store.ready().await.map_err(storage_error)?;
    Ok(Json(Health { ready: true }))
}

async fn submit(
    State(shared): State<Shared>,
    body: Body<Submit>,
) -> Result<(StatusCode, Json<TaskView>), Error> {
    let input = parse(body)?;
    if !(1..=MAX_TIMEOUT_MS).contains(&input.timeout_ms) {
        return Err(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("timeout_ms must be 1..={MAX_TIMEOUT_MS}"),
        ));
    }
    let id = Uuid::new_v4().to_string();
    let task = Task::new(id, input.payload.into(), input.max_attempts)
        .map_err(|e| error(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))?;
    let entry = Entry::new(task, input.timeout_ms);
    let view = entry.view();
    shared.store.submit(entry).await.map_err(storage_error)?;
    Ok((StatusCode::CREATED, Json(view)))
}

async fn list(State(shared): State<Shared>) -> Result<Json<Vec<TaskView>>, Error> {
    shared.store.list().await.map(Json).map_err(storage_error)
}

async fn detail(State(shared): State<Shared>, path: TaskPath) -> Result<Json<TaskView>, Error> {
    let id = task_id(path)?;
    shared
        .store
        .detail(&id)
        .await
        .map(Json)
        .map_err(storage_error)
}

async fn claim(
    State(shared): State<Shared>,
    body: Body<ClaimRequest>,
) -> Result<axum::response::Response, Error> {
    use axum::response::IntoResponse;
    let input = parse(body)?;
    check_worker(&input.worker_id)?;
    match shared
        .store
        .claim(&input.worker_id, shared.grace_ms)
        .await
        .map_err(storage_error)?
    {
        Some(assigned) => Ok(Json(assigned).into_response()),
        None => Ok(StatusCode::NO_CONTENT.into_response()),
    }
}

async fn complete(
    State(shared): State<Shared>,
    path: TaskPath,
    body: Body<Completion>,
) -> Result<Json<TaskView>, Error> {
    let id = task_id(path)?;
    let report = parse(body)?;
    check_worker(&report.worker_id)?;
    shared
        .store
        .complete(&id, report)
        .await
        .map(Json)
        .map_err(storage_error)
}
