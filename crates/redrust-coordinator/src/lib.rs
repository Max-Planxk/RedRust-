//! One process owns all tasks. No lock guard crosses an await.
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
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
};
use uuid::Uuid;

const CAPACITY: usize = 1024;
type Shared = Arc<Mutex<Store>>;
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

#[derive(Default)]
struct Store {
    tasks: BTreeMap<String, Entry>,
    pending: VecDeque<String>,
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

    fn finish(&mut self, report: Completion) -> Result<TaskView, Error> {
        if self.task.status() != TaskStatus::Running
            || self.worker_id.as_ref() != Some(&report.worker_id)
            || self.token.as_ref() != Some(&report.claim_token)
        {
            return Err(error(StatusCode::CONFLICT, "no matching active claim"));
        }
        // Trust the local worker's computation, but check the result shape and bounds.
        let status = match (self.task.kind(), report.outcome) {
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
                return Err(error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "outcome incompatible with payload",
                ));
            }
        };
        self.task
            .transition_to(status)
            .expect("running task can finish");
        self.result = Some(report.outcome);
        self.token = None;
        Ok(self.view())
    }
}

pub fn app() -> Router {
    Router::new()
        .route("/health", get(async || Json(Health { ready: true })))
        .route("/tasks", post(submit).get(list))
        .route("/tasks/{id}", get(detail))
        .route("/workers/claim", post(claim))
        .route("/tasks/{id}/complete", post(complete))
        .fallback(async || error(StatusCode::NOT_FOUND, "unknown route"))
        .method_not_allowed_fallback(async || {
            error(StatusCode::METHOD_NOT_ALLOWED, "unsupported method")
        })
        .layer(DefaultBodyLimit::max(16 * 1024))
        .with_state(Shared::default())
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
    let mut store = shared.lock().unwrap();
    if store.tasks.len() >= CAPACITY {
        return Err(error(StatusCode::SERVICE_UNAVAILABLE, "task store full"));
    }
    store.pending.push_back(id.clone());
    store.tasks.insert(id, entry);
    Ok((StatusCode::CREATED, Json(view)))
}

async fn list(State(shared): State<Shared>) -> Json<Vec<TaskView>> {
    Json(
        shared
            .lock()
            .unwrap()
            .tasks
            .values()
            .map(Entry::view)
            .collect(),
    )
}

fn missing() -> Error {
    error(StatusCode::NOT_FOUND, "unknown task")
}

async fn detail(State(shared): State<Shared>, path: TaskPath) -> Result<Json<TaskView>, Error> {
    let id = task_id(path)?;
    let store = shared.lock().unwrap();
    Ok(Json(store.tasks.get(&id).ok_or_else(missing)?.view()))
}

async fn claim(
    State(shared): State<Shared>,
    body: Body<ClaimRequest>,
) -> Result<axum::response::Response, Error> {
    use axum::response::IntoResponse;
    let input = parse(body)?;
    check_worker(&input.worker_id)?;
    let assigned = {
        let mut store = shared.lock().unwrap();
        let Some(id) = store.pending.pop_front() else {
            return Ok(StatusCode::NO_CONTENT.into_response());
        };
        let entry = store.tasks.get_mut(&id).expect("queued tasks are retained");
        entry
            .task
            .transition_to(TaskStatus::Running)
            .expect("only pending tasks are queued");
        let claim_token = Uuid::new_v4().to_string();
        entry.worker_id = Some(input.worker_id);
        entry.token = Some(claim_token.clone());
        Claim {
            id,
            payload: entry.task.kind().into(),
            timeout_ms: entry.timeout_ms,
            claim_token,
        }
    };
    Ok(Json(assigned).into_response())
}

async fn complete(
    State(shared): State<Shared>,
    path: TaskPath,
    body: Body<Completion>,
) -> Result<Json<TaskView>, Error> {
    let id = task_id(path)?;
    let report = parse(body)?;
    check_worker(&report.worker_id)?;
    let mut store = shared.lock().unwrap();
    let entry = store.tasks.get_mut(&id).ok_or_else(missing)?;
    entry.finish(report).map(Json)
}
