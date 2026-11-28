//! The sync client: one blocking HTTP round trip. It runs in `snip sync`,
//! in the detached child a mutating command leaves behind, and on a thread
//! in the TUI. There is no daemon.

use crate::app::App;
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use snip_core::{
    sync::{self, Outcome, SyncResponse},
    Error, Result,
};
use std::{
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    process::{Command, Stdio},
    time::Duration,
};

pub fn configured(app: &App) -> bool {
    app.cfg.server_url().is_some()
}

fn token(app: &App) -> Result<String> {
    let server = app.cfg.server.clone().unwrap_or_default();
    if let Some(token) = server.token.filter(|t| !t.is_empty()) {
        return Ok(token);
    }
    if let Some(file) = server.token_file.filter(|f| !f.is_empty()) {
        let path = snip_core::paths::expand(&file);
        return fs::read_to_string(&path)
            .map(|t| t.trim().to_string())
            .map_err(|e| Error::sync(format!("cannot read the token file {}: {e}", path.display())));
    }
    match std::env::var("SNIP_TOKEN") {
        Ok(token) if !token.is_empty() => Ok(token),
        _ => Err(Error::sync("no sync token: set server.token_file or server.token in the config, or SNIP_TOKEN")),
    }
}

/// A config file that holds the token should not be readable by others.
pub fn token_warning(app: &App) -> Option<String> {
    app.cfg.server.as_ref()?.token.as_ref()?;
    let mode = fs::metadata(&app.config_file).ok()?.permissions().mode();
    (mode & 0o077 != 0).then(|| {
        format!(
            "warning: {} contains the sync token and is readable by other users (chmod 600 it)",
            app.config_file.display()
        )
    })
}

fn gzip(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes)?;
    encoder.finish()
}

fn body(response: ureq::Response) -> std::io::Result<String> {
    let gzipped = response.header("content-encoding").is_some_and(|e| e.eq_ignore_ascii_case("gzip"));
    let mut raw = Vec::new();
    response.into_reader().take(64 << 20).read_to_end(&mut raw)?;
    let mut text = String::new();
    if gzipped {
        GzDecoder::new(raw.as_slice()).read_to_string(&mut text)?;
    } else {
        text = String::from_utf8_lossy(&raw).into_owned();
    }
    Ok(text)
}

fn round_trip(app: &App, request: &sync::SyncRequest) -> Result<SyncResponse> {
    let url = app.cfg.server_url().ok_or_else(|| Error::sync("no server is configured"))?;
    let url = format!("{}/v1/sync", url.trim_end_matches('/'));
    let payload = gzip(&serde_json::to_vec(request)?)?;
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).build();
    let result = agent
        .post(&url)
        .set("authorization", &format!("Bearer {}", token(app)?))
        .set("content-type", "application/json")
        .set("content-encoding", "gzip")
        .set("accept-encoding", "gzip")
        .send_bytes(&payload);
    match result {
        Ok(response) => {
            let text = body(response).map_err(|e| Error::sync(format!("{url}: {e}")))?;
            serde_json::from_str(&text).map_err(|e| Error::sync(format!("{url}: unexpected answer: {e}")))
        }
        Err(ureq::Error::Status(code, response)) => {
            let text = body(response).unwrap_or_default();
            let message = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
                .unwrap_or_else(|| format!("HTTP {code}"));
            Err(Error::sync(format!("server: {message}")))
        }
        Err(e) => Err(Error::sync(format!("offline: {e}"))),
    }
}

/// Syncs now. A lock file keeps two syncs from running at once: with `wait`
/// this one queues behind the other, without it this one gives way.
pub fn sync(app: &App, wait: bool) -> Result<Outcome> {
    if !configured(app) {
        return Err(Error::user("no_server", "no server is configured; add a [server] section to the config"));
    }
    fs::create_dir_all(&app.state_dir)?;
    let lock = fs::File::create(app.state_dir.join("sync.lock"))?;
    if wait {
        lock.lock()?;
    } else if lock.try_lock().is_err() {
        return Ok(Outcome::default());
    }
    let store = app.store()?;
    let round = || {
        let request = sync::request(&store)?;
        let response = round_trip(app, &request)?;
        sync::complete(&store, app.now(), &request, &response)
    };
    let result = round().and_then(|first| {
        // A replaced relay was noticed and everything queued again: send it now.
        let refill = store.meta("sync_cursor")?.as_deref() == Some("0") && !store.dirty()?.is_empty();
        if !refill {
            return Ok(first);
        }
        let second = round()?;
        Ok(Outcome { pushed: first.pushed + second.pushed, pulled: first.pulled + second.pulled })
    });
    if let Err(e) = &result {
        // Failures are quiet; `status` shows the last one.
        let _ = store.set_meta("last_sync_error", Some(&e.message));
        let _ = fs::write(app.state_dir.join("last-sync-error"), format!("{}\n", e.message));
    } else {
        let _ = fs::remove_file(app.state_dir.join("last-sync-error"));
    }
    result
}

/// After a mutating command: leave a `snip sync --quiet` behind and exit.
/// The child lives for one request.
pub fn spawn_detached(app: &App) {
    if !configured(app) || std::env::var_os("SNIP_NO_AUTOSYNC").is_some() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let _ = Command::new(exe)
        .args(["sync", "--quiet"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
}
