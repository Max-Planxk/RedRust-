use redrust_core::Task;
use redrust_protocol::*;
use redrust_worker::{ExecutionError, ExecutionOutput, execute};
use reqwest::{Client, StatusCode, Url, redirect};
use std::{env, error::Error, time::Duration};
use tokio::time::sleep;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn localhost(input: &str) -> Result<Url> {
    let mut url = Url::parse(input)?;
    if url.scheme() != "http"
        || !matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("expected an HTTP origin on 127.0.0.1 or localhost".into());
    }
    url.set_host(Some("127.0.0.1"))?;
    Ok(url)
}

fn options() -> Result<(Url, ClaimRequest)> {
    let usage = "usage: network-worker --coordinator http://127.0.0.1:8080 --worker-id NAME";
    let mut args = env::args().skip(1);
    let mut base = None;
    let mut worker = None;
    while let Some(flag) = args.next() {
        let value = args.next().ok_or(usage)?;
        match flag.as_str() {
            "--coordinator" if base.is_none() => base = Some(localhost(&value)?),
            "--worker-id" if worker.is_none() && valid_worker(&value) => worker = Some(value),
            _ => return Err(usage.into()),
        }
    }
    Ok((
        base.ok_or(usage)?,
        ClaimRequest {
            worker_id: worker.ok_or(usage)?,
        },
    ))
}

enum Delivery {
    Claim,
    Report,
}

// Retry a claim only on connect failure or explicit unavailability. Never
// execute without a fresh response. A report always reuses its fencing token.
async fn send(
    kind: Delivery,
    request: impl Fn() -> reqwest::RequestBuilder,
) -> Result<reqwest::Response> {
    for attempt in 0..=2 {
        match request().send().await {
            Ok(response)
                if (matches!(kind, Delivery::Claim)
                    && response.status() != StatusCode::SERVICE_UNAVAILABLE)
                    || !response.status().is_server_error()
                    || attempt == 2 =>
            {
                return Ok(response);
            }
            Err(error)
                if attempt == 2
                    || error.is_builder()
                    || (matches!(kind, Delivery::Claim) && !error.is_connect()) =>
            {
                return Err(error.into());
            }
            _ => sleep(Duration::from_millis(200 << attempt)).await,
        }
    }
    unreachable!()
}

async fn poll(client: &Client, base: &Url, worker: &ClaimRequest) -> Result<bool> {
    let claims = base.join("workers/claim")?;
    let response = send(Delivery::Claim, || client.post(claims.clone()).json(worker))
        .await?
        .error_for_status()?;
    if response.status() == StatusCode::NO_CONTENT {
        return Ok(false);
    }
    if response.status() != StatusCode::OK {
        return Err("unexpected claim status".into());
    }
    let claim: Claim = response.json().await?;
    if !(1..=MAX_TIMEOUT_MS).contains(&claim.timeout_ms) {
        return Err("invalid execution timeout".into());
    }
    // This temporary task has one local run. Only the coordinator tracks attempts.
    let mut task = Task::new(claim.id, claim.payload.into(), 1)?;
    println!("{} claimed {}", worker.worker_id, task.id());
    let outcome = match execute(&mut task, Duration::from_millis(claim.timeout_ms)).await {
        Ok(ExecutionOutput::Sum(total)) => Outcome::Sum { total },
        Ok(ExecutionOutput::Delay { milliseconds }) => Outcome::Delay { milliseconds },
        Err(ExecutionError::TimedOut(_)) => Outcome::Failed {
            reason: Failure::TimedOut,
        },
        Err(ExecutionError::SumOverflow) => Outcome::Failed {
            reason: Failure::SumOverflow,
        },
        Err(e) => return Err(e.into()),
    };
    let report = Completion {
        worker_id: worker.worker_id.clone(),
        claim_token: claim.claim_token,
        outcome,
    };
    let mut endpoint = base.clone();
    endpoint
        .path_segments_mut()
        .unwrap()
        .extend(["tasks", task.id(), "complete"]);
    let response = send(Delivery::Report, || {
        client.post(endpoint.clone()).json(&report)
    })
    .await?;
    if response.status() == StatusCode::CONFLICT {
        eprintln!(
            "{} discarded stale or duplicate report for {}",
            worker.worker_id,
            task.id()
        );
        return Ok(true);
    }
    let response = response.error_for_status()?;
    if response.status() != StatusCode::OK {
        return Err("unexpected completion status".into());
    }
    println!("{} completed {}: {outcome:?}", worker.worker_id, task.id());
    Ok(true)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let (base, worker) = options()?;
    let client = Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(5))
        .build()?;
    // Observe Ctrl+C independently; finish any in-flight claim and report first.
    let mut shutdown = tokio::spawn(tokio::signal::ctrl_c());
    while !shutdown.is_finished() {
        if !poll(&client, &base, &worker).await? {
            tokio::select! {
                signal = &mut shutdown => { signal??; return Ok(()); }
                _ = sleep(Duration::from_millis(500)) => {}
            }
        }
    }
    shutdown.await??;
    Ok(())
}

#[test]
fn restricts_origin() {
    assert_eq!(
        localhost("http://localhost:8080").unwrap().as_str(),
        "http://127.0.0.1:8080/"
    );
    for invalid in [
        "https://localhost",
        "http://127.0.0.1@example.org",
        "http://0.0.0.0",
        "http://localhost/path",
    ] {
        assert!(localhost(invalid).is_err());
    }
}
