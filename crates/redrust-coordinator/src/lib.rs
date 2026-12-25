//! Phase 3 HTTP contract, shared lifecycle checks and selectable storage.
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
use std::{env, sync::Arc};
use storage::{Backend, StoreError};
use uuid::Uuid;

const CAPACITY: usize = 1024;
type Shared = Arc<Backend>;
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
}

impl Entry {
    fn view(&self) -> TaskView {
        TaskView {
            id: self.task.id().into(),
            status: self.task.status().into(),
            attempts: self.task.attempts(),
            max_attempts: self.task.max_attempts(),
            timeout_ms: self.timeout_ms,
            worker_id: self.worker_id.clone(),
            result: self.result,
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

    fn assign(&mut self, worker: &str) -> Result<Claim, StoreError> {
        let claim_token = Uuid::new_v4().to_string();
        self.start(worker)?;
        self.token = Some(claim_token.clone());
        Ok(Claim {
            id: self.task.id().into(),
            payload: self.task.kind().into(),
            timeout_ms: self.timeout_ms,
            claim_token,
        })
    }

    fn finish(&mut self, report: Completion) -> Result<TaskView, StoreError> {
        if self.task.status() != TaskStatus::Running
            || self.worker_id.as_ref() != Some(&report.worker_id)
            || self.token.as_ref() != Some(&report.claim_token)
        {
            return Err(StoreError::Conflict);
        }
        self.apply(report.outcome)?;
        Ok(self.view())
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
                    reason: Failure::TimedOut,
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
        Ok(())
    }
}

pub fn app() -> Router {
    router(Backend::default())
}

pub fn redis_app(url: &str, namespace: &str) -> Result<Router, &'static str> {
    Backend::redis(url, namespace).map(router)
}

fn setting(name: &str, default: &str) -> Result<String, &'static str> {
    match env::var(name) {
        Ok(value) => Ok(value),
        Err(env::VarError::NotPresent) => Ok(default.into()),
        Err(_) => Err("invalid storage configuration"),
    }
}

pub fn configured_app() -> Result<Router, &'static str> {
    match setting("REDRUST_STORAGE", "memory")?.as_str() {
        "memory" => Ok(app()),
        "redis" => redis_app(
            &setting("REDRUST_REDIS_URL", "redis://127.0.0.1:6379/")?,
            &setting("REDRUST_NAMESPACE", "local")?,
        ),
        _ => Err("REDRUST_STORAGE must be memory or redis"),
    }
}

fn router(backend: Backend) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/tasks", post(submit).get(list))
        .route("/tasks/{id}", get(detail))
        .route("/workers/claim", post(claim))
        .route("/tasks/{id}/complete", post(complete))
        .fallback(async || error(StatusCode::NOT_FOUND, "unknown route"))
        .method_not_allowed_fallback(async || {
            error(StatusCode::METHOD_NOT_ALLOWED, "unsupported method")
        })
        .layer(DefaultBodyLimit::max(16 * 1024))
        .with_state(Arc::new(backend))
}

async fn health(State(shared): State<Shared>) -> Result<Json<Health>, Error> {
    shared.ready().await.map_err(storage_error)?;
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
    let task = Task::new(id.clone(), input.payload.into(), input.max_attempts)
        .map_err(|e| error(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))?;
    let entry = Entry {
        task,
        timeout_ms: input.timeout_ms,
        worker_id: None,
        token: None,
        result: None,
    };
    let view = entry.view();
    shared.submit(entry).await.map_err(storage_error)?;
    Ok((StatusCode::CREATED, Json(view)))
}

async fn list(State(shared): State<Shared>) -> Result<Json<Vec<TaskView>>, Error> {
    shared.list().await.map(Json).map_err(storage_error)
}

async fn detail(State(shared): State<Shared>, path: TaskPath) -> Result<Json<TaskView>, Error> {
    let id = task_id(path)?;
    shared.detail(&id).await.map(Json).map_err(storage_error)
}

async fn claim(
    State(shared): State<Shared>,
    body: Body<ClaimRequest>,
) -> Result<axum::response::Response, Error> {
    use axum::response::IntoResponse;
    let input = parse(body)?;
    check_worker(&input.worker_id)?;
    match shared
        .claim(&input.worker_id)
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
        .complete(&id, report)
        .await
        .map(Json)
        .map_err(storage_error)
}
