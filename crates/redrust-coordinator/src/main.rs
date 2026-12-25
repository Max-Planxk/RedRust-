#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let app = redrust_coordinator::configured_app()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
    println!("Listening on http://{}", listener.local_addr()?);
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
