#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let app = redrust_coordinator::configured_app()?;
    if redrust_protocol::worker_config::private_network()? {
        let workers =
            tokio::net::TcpListener::bind((redrust_protocol::worker_config::PRIVATE_HOST, 8080))
                .await?;
        // Rootless Podman may forward the loopback mapping to either interface.
        let ingress = tokio::net::TcpListener::bind(("10.89.77.10", 8080)).await?;
        tokio::try_join!(serve(workers, app.clone()), serve(ingress, app))?;
    } else {
        let port = match std::env::var("REDRUST_PORT") {
            Ok(value) => value.parse::<std::num::NonZeroU16>()?.get(),
            Err(std::env::VarError::NotPresent) => 8080,
            Err(_) => return Err("invalid REDRUST_PORT".into()),
        };
        serve(
            tokio::net::TcpListener::bind(("127.0.0.1", port)).await?,
            app,
        )
        .await?;
    }
    Ok(())
}

async fn serve(listener: tokio::net::TcpListener, app: axum::Router) -> std::io::Result<()> {
    println!("Listening on http://{}", listener.local_addr()?);
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
}
