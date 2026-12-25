use redrust_core::Task;
use redrust_protocol::*;
use redrust_worker::{ExecutionError, ExecutionOutput, execute};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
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

fn origin(input: &str, private: bool) -> Result<Url> {
    if !private {
        return localhost(input);
    }
    if input != format!("http://{}:8080", worker_config::PRIVATE_HOST) {
        return Err("private workers require the dedicated coordinator endpoint".into());
    }
    Ok(Url::parse(input)?)
}

fn options(private: bool) -> Result<(Url, ClaimRequest)> {
    let usage = "usage: network-worker --coordinator http://127.0.0.1:8080 --worker-id NAME";
    let mut args = env::args().skip(1);
    let mut base = None;
    let mut worker = None;
    while let Some(flag) = args.next() {
        let value = args.next().ok_or(usage)?;
        match flag.as_str() {
            "--coordinator" if base.is_none() => base = Some(origin(&value, private)?),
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
    if matches!(
        response.status(),
        StatusCode::CONFLICT | StatusCode::NOT_FOUND
    ) {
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

async fn heartbeat(client: Client, endpoint: Url, worker: ClaimRequest) {
    loop {
        let response = client
            .post(endpoint.clone())
            .json(&worker)
            .timeout(Duration::from_secs(2))
            .send()
            .await;
        if !matches!(response, Ok(ref r) if r.status()==StatusCode::NO_CONTENT) {
            eprintln!("Heartbeat not acknowledged");
        }
        sleep(Duration::from_secs(2)).await;
    }
}

fn transient(error: &(dyn Error + 'static)) -> bool {
    error.downcast_ref::<reqwest::Error>().is_some_and(|e| {
        e.is_connect()
            || e.is_timeout()
            || e.is_request()
            || e.is_body()
            || e.status().is_some_and(|s| s.is_server_error())
    })
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let private = worker_config::private_network()?;
    let (base, worker) = options(private)?;
    let mut headers = HeaderMap::new();
    if let Some(secret) = worker_config::token(private)? {
        let mut value = HeaderValue::from_str(&format!("Bearer {secret}"))?;
        value.set_sensitive(true);
        headers.insert(AUTHORIZATION, value);
    }
    let client = Client::builder()
        .default_headers(headers)
        .no_proxy()
        .redirect(redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(5))
        .build()?;
    let pulse = tokio::spawn(heartbeat(
        client.clone(),
        base.join("workers/heartbeat")?,
        ClaimRequest {
            worker_id: worker.worker_id.clone(),
        },
    ));
    // Observe Ctrl+C independently; finish any in-flight claim and report first.
    let mut shutdown = tokio::spawn(tokio::signal::ctrl_c());
    let mut pause = 500;
    while !shutdown.is_finished() {
        match poll(&client, &base, &worker).await {
            Ok(worked) => {
                pause = 500;
                if worked {
                    continue;
                }
            }
            Err(e) if transient(e.as_ref()) => {
                // Begin a new poll after an outage. Never rerun a cached assignment.
                pause = (pause * 2).min(5000);
                eprintln!("Coordinator unavailable; next poll in {pause} ms");
            }
            Err(e) => return Err(e),
        }
        tokio::select! {
            signal = &mut shutdown => { signal??; pulse.abort(); return Ok(()); }
            _ = sleep(Duration::from_millis(pause)) => {}
        }
    }
    pulse.abort();
    shutdown.await??;
    Ok(())
}

#[test]
fn restricts_origin() {
    assert!(origin("http://10.89.76.10:8080", true).is_ok());
    assert!(origin("http://10.89.76.10:8080", false).is_err());
    assert!(origin("http://10.89.77.11:6379", true).is_err());
    assert!(origin("http://example.org", true).is_err());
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
