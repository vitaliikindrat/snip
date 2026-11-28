//! snip-server: a relay that moves snip data between one person's devices.
//! It stores the newest version of each record and hands devices what they
//! have not seen. No timer logic, no accounts, plain HTTP.

use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::json;
use snip_core::{
    relay::{Relay, RelayError},
    sync::SyncRequest,
};
use std::sync::{Arc, Mutex};
use tower_http::{compression::CompressionLayer, decompression::RequestDecompressionLayer};

struct Shared {
    relay: Mutex<Relay>,
    token: String,
}

pub fn app(relay: Relay, token: String) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/v1/sync", post(sync))
        .layer(DefaultBodyLimit::max(64 << 20))
        .layer(RequestDecompressionLayer::new())
        .layer(CompressionLayer::new())
        .with_state(Arc::new(Shared { relay: Mutex::new(relay), token }))
}

fn error(status: StatusCode, code: &str, message: impl std::fmt::Display) -> Response {
    (status, Json(json!({"error": {"code": code, "message": message.to_string()}}))).into_response()
}

/// Compares every byte whatever the input, so timing does not reveal how
/// much of a guessed token was right.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

fn authorized(headers: &HeaderMap, token: &str) -> bool {
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    given.is_some_and(|given| same(given.as_bytes(), token.as_bytes()))
}

/// Liveness and readiness: the process answers and so does its database.
async fn healthz(State(shared): State<Arc<Shared>>) -> Response {
    let ready = shared.relay.lock().map(|relay| relay.ping().is_ok()).unwrap_or(false);
    if ready {
        (StatusCode::OK, "ok\n").into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "database unavailable\n").into_response()
    }
}

async fn sync(State(shared): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    if !authorized(&headers, &shared.token) {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "missing or wrong bearer token");
    }
    let request: SyncRequest = match serde_json::from_slice(&body) {
        Ok(request) => request,
        // A request this server cannot even read is most likely a newer protocol.
        Err(e) => return error(StatusCode::BAD_REQUEST, "bad_request", format!("unreadable sync request: {e}")),
    };
    let now = jiff::Timestamp::now().as_millisecond();
    let Ok(mut relay) = shared.relay.lock() else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "database", "the relay is unavailable");
    };
    match relay.sync(&request, now) {
        Ok(response) => Json(response).into_response(),
        Err(e @ RelayError::Database(_)) => error(StatusCode::INTERNAL_SERVER_ERROR, e.code(), &e),
        Err(e) => error(StatusCode::BAD_REQUEST, e.code(), &e),
    }
}
