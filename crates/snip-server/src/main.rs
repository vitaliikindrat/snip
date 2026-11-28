use snip_core::relay::Relay;
use std::{env, path::PathBuf, process::exit};

fn var(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.trim().is_empty())
}

/// `SNIP_TOKEN`, or the contents of `SNIP_TOKEN_FILE`.
fn token() -> Result<String, String> {
    if let Some(token) = var("SNIP_TOKEN") {
        return Ok(token.trim().to_string());
    }
    let Some(file) = var("SNIP_TOKEN_FILE") else {
        return Err("no token: set SNIP_TOKEN or SNIP_TOKEN_FILE".into());
    };
    match std::fs::read_to_string(&file) {
        Ok(token) if !token.trim().is_empty() => Ok(token.trim().to_string()),
        Ok(_) => Err(format!("the token file {file} is empty")),
        Err(e) => Err(format!("cannot read the token file {file}: {e}")),
    }
}

async fn shutdown() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if env::args().any(|arg| arg == "--version" || arg == "-V") {
        println!("snip-server {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let fail = |message: String| -> ! {
        eprintln!("snip-server: {message}");
        exit(1)
    };
    let token = token().unwrap_or_else(|e| fail(e));
    let listen = var("SNIP_LISTEN").unwrap_or_else(|| "0.0.0.0:7647".into());
    let data = PathBuf::from(var("SNIP_DATA").unwrap_or_else(|| "/data".into()));
    if let Err(e) = std::fs::create_dir_all(&data) {
        fail(format!("cannot create the data directory {}: {e}", data.display()));
    }
    let database = data.join("snip-server.db");
    let relay = Relay::open(&database).unwrap_or_else(|e| fail(format!("{}: {e}", database.display())));
    let listener = tokio::net::TcpListener::bind(&listen).await.unwrap_or_else(|e| fail(format!("cannot listen on {listen}: {e}")));
    eprintln!("snip-server {}: listening on {listen}, data in {}", env!("CARGO_PKG_VERSION"), database.display());
    if let Err(e) = axum::serve(listener, snip_server::app(relay, token)).with_graceful_shutdown(shutdown()).await {
        fail(e.to_string());
    }
}
