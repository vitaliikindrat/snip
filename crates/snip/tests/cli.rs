//! The binary from the outside: golden files for every `--json` output,
//! exit codes, and a real sync through a real server.

use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU32, Ordering},
};

const MIN: i64 = 60_000;

/// One device: its own database, config and data directory, and optionally a
/// pinned clock.
struct Device {
    dir: PathBuf,
    now: Option<i64>,
}

static NEXT: AtomicU32 = AtomicU32::new(0);

impl Device {
    fn new(now: Option<&str>) -> Device {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("snip-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Device { dir, now: now.map(|t| t.parse::<jiff::Timestamp>().unwrap().as_millisecond()) }
    }

    fn advance(&mut self, ms: i64) {
        self.now = self.now.map(|now| now + ms);
    }

    fn configure(&self, config: &str) {
        std::fs::write(self.dir.join("config.toml"), config).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_snip"));
        command
            .args(args)
            .env_clear()
            .env("HOME", &self.dir)
            .env("SNIP_DB", self.dir.join("snip.db"))
            .env("SNIP_CONFIG", self.dir.join("config.toml"))
            .env("XDG_DATA_HOME", self.dir.join("data"))
            .env("XDG_STATE_HOME", self.dir.join("state"))
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("TZ", "UTC");
        if let Some(now) = self.now {
            command.env("SNIP_NOW", now.to_string());
        }
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Runs with `--json`, expects success, and returns the one object printed.
    fn json(&self, args: &[&str]) -> Value {
        let mut args = args.to_vec();
        args.push("--json");
        let output = self.run(&args);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "snip {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("snip {args:?} did not print JSON ({e}): {stdout}"))
    }

    /// Runs with `--json`, expects this exit code, and returns the error object.
    fn fails(&self, args: &[&str], code: i32) -> Value {
        let mut args = args.to_vec();
        args.push("--json");
        let output = self.run(&args);
        assert_eq!(output.status.code(), Some(code), "snip {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        assert!(output.stdout.is_empty(), "an error prints nothing on stdout");
        serde_json::from_slice(&output.stderr).unwrap()
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Replaces what differs from run to run: ids, stamps, the temp directory.
fn scrub(value: &mut Value, dir: &Path) {
    match value {
        Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                let is_uuid = value.as_str().is_some_and(|s| s.len() == 36 && s.matches('-').count() == 4);
                match key.as_str() {
                    "id" | "entry_id" | "current_entry_id" | "target" if is_uuid => *value = Value::from("<id>"),
                    "updated_at" => *value = Value::from("<stamp>"),
                    _ => scrub(value, dir),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| scrub(item, dir)),
        Value::String(text) => {
            let dir = dir.to_string_lossy();
            if text.contains(dir.as_ref()) {
                *text = text.replace(dir.as_ref(), "<dir>");
            }
        }
        _ => {}
    }
}

/// Compares with `tests/golden/<name>.json`. `SNIP_UPDATE_GOLDEN=1` rewrites
/// the files instead.
fn golden(device: &Device, name: &str, mut value: Value) {
    scrub(&mut value, &device.dir);
    let text = format!("{}\n", serde_json::to_string_pretty(&value).unwrap());
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(format!("{name}.json"));
    if std::env::var_os("SNIP_UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, &text).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("missing golden file {}", path.display()));
    assert_eq!(text, expected, "{name}.json differs; SNIP_UPDATE_GOLDEN=1 rewrites it");
}

#[test]
fn json_outputs_match_their_golden_files() {
    let mut d = Device::new(Some("2026-11-28T10:00:00Z"));
    golden(&d, "status-idle", d.json(&["status"]));
    golden(&d, "entry-add", d.json(&["entry", "add", "kubernetes in action book", "--tag", "learning"]));
    d.json(&["entry", "add", "guitar", "--tag", "music", "--notes-dir", "~/music/notes"]);
    golden(&d, "goal-set", d.json(&["goal", "set", "kube", "1h"]));
    d.json(&["goal", "set", "#music", "5h", "--weekly"]);
    golden(&d, "log-add", d.json(&["log", "add", "guitar", "--start", "yesterday 20:00", "--for", "45m"]));
    d.json(&["log", "add", "kube", "--start", "08:00", "--end", "08:30"]);

    golden(&d, "start", d.json(&["start", "kube"]));
    d.advance(42 * MIN + 10_000);
    golden(&d, "status-running", d.json(&["status"]));
    golden(&d, "pause", d.json(&["pause"]));
    d.advance(5 * MIN);
    golden(&d, "status-paused", d.json(&["status"]));
    golden(&d, "pomodoro-on", d.json(&["pomodoro", "on"]));
    d.json(&["resume"]);
    d.advance(28 * MIN + 12_000);
    golden(&d, "status-pomodoro-due", d.json(&["status"]));
    golden(&d, "pomodoro-break", d.json(&["pomodoro", "break"]));
    d.advance(2 * MIN);

    golden(&d, "entry-list", d.json(&["entry", "list"]));
    golden(&d, "entry-edit", d.json(&["entry", "edit", "guitar", "--name", "bass", "--tag", "+low", "--tag", "-music"]));
    golden(&d, "log", d.json(&["log", "--since", "2026-11-01"]));
    golden(&d, "log-sessions", d.json(&["log", "--sessions", "--entry", "kube"]));
    golden(&d, "stats", d.json(&["stats", "--range", "7d"]));
    golden(&d, "stats-entry", d.json(&["stats", "--entry", "kube", "--range", "7d"]));
    golden(&d, "goal-list", d.json(&["goal", "list"]));
    golden(&d, "note-path", d.json(&["note", "--path"]));
    golden(&d, "note-list", d.json(&["note", "list", "bass"]));
    golden(&d, "config-path", d.json(&["config", "path"]));
    golden(&d, "config-show", d.json(&["config", "show"]));
    golden(&d, "stop", d.json(&["stop"]));
    golden(&d, "void", d.json(&["void"]));
    d.advance(3 * MIN);
    d.json(&["stop"]);
    golden(&d, "export", d.json(&["export"]));

    golden(&d, "error-unknown-entry", d.fails(&["start", "piano"], 1));
    golden(&d, "error-nothing-to-do", d.fails(&["pause"], 2));
    // The message names the other interval by its id, which no golden file can hold.
    let overlap = d.fails(&["log", "add", "kube", "--start", "08:10", "--for", "5m"], 1);
    assert_eq!(overlap["error"]["code"], "overlap");
    assert!(overlap["error"]["message"].as_str().unwrap().starts_with("that overlaps kubernetes in action book 2026-11-28 08:00 to 08:30"));
    golden(&d, "error-no-server", d.fails(&["sync"], 1));
}

#[test]
fn text_is_the_default_and_config_can_change_it() {
    let d = Device::new(Some("2026-11-28T10:00:00Z"));
    let text = |args: &[&str]| String::from_utf8(d.run(args).stdout).unwrap();
    assert_eq!(text(&["status"]), "idle (today 0s)\n");
    assert_eq!(text(&["start", "guitar", "--create", "--at", "-42m"]), "started: guitar\n");
    assert_eq!(text(&["status"]), "running: guitar 42:00 (today 42m)\n");
    assert_eq!(text(&["start", "gui"]), "already running: guitar\n");

    d.configure("output = \"json\"\n");
    let status: Value = serde_json::from_str(&text(&["status"])).unwrap();
    assert_eq!((&status["v"], &status["state"]), (&Value::from(1), &Value::from("running")));

    // A typo in the config is an error with the line number, not a silent default.
    d.configure("output = \"text\"\nstale_afterr = \"4h\"\n");
    let output = d.run(&["status"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("line 2"));
}

#[test]
fn destructive_commands_need_confirmation() {
    let d = Device::new(Some("2026-11-28T10:00:00Z"));
    d.json(&["entry", "add", "guitar"]);
    // No terminal and no --yes: refused.
    assert_eq!(d.fails(&["entry", "rm", "guitar"], 1)["error"]["code"], "confirmation_needed");
    let export = d.dir.join("backup.json");
    d.json(&["export", "--file", export.to_str().unwrap()]);
    assert_eq!(d.fails(&["import", "--file", export.to_str().unwrap(), "--replace"], 1)["error"]["code"], "confirmation_needed");
    assert_eq!(d.json(&["entry", "rm", "guitar", "--yes"])["intervals"], 0);

    // Merge is the default and repeating it changes nothing: the tombstone is newer than the file.
    assert_eq!(d.json(&["import", "--file", export.to_str().unwrap()])["changed"], 0);
    // Replace brings the file back.
    assert_eq!(d.json(&["import", "--file", export.to_str().unwrap(), "--replace", "--yes"])["changed"], 1);
    assert_eq!(d.json(&["entry", "list"])["entries"][0]["slug"], "guitar");
    // Import has no stdin default.
    assert_eq!(d.run(&["import"]).status.code(), Some(2));
}

#[test]
fn notes_are_files_opened_in_the_editor() {
    let d = Device::new(Some("2026-11-28T01:30:00Z"));
    d.json(&["entry", "add", "guitar", "--tag", "music"]);
    // 01:30 belongs to the previous logical day.
    let path = d.json(&["note", "guitar", "--path"])["path"].as_str().unwrap().to_string();
    assert!(path.ends_with("data/snip/notes/guitar/2026-11-27.md"), "{path}");

    // An editor that changes nothing leaves no file behind.
    d.configure("editor = \"true\"\n");
    assert_eq!(d.json(&["note", "guitar"])["exists"], false);
    assert!(!Path::new(&path).exists());

    // One that writes keeps it, starting from the template.
    d.configure("editor = \"sh -c 'echo practiced scales >> \\\"$0\\\"'\"\n[notes]\ntemplate = \"# {entry} {date} {tags}\\n\"\n");
    assert_eq!(d.json(&["note", "guitar"])["exists"], true);
    let printed = String::from_utf8(d.run(&["note", "guitar", "--print"]).stdout).unwrap();
    assert_eq!(printed, "# guitar 2026-11-27 #music\npracticed scales\n");
    assert_eq!(d.json(&["note", "list", "guitar"])["notes"][0]["date"], "2026-11-27");

    // A linked directory that does not exist is an error naming the path, never created.
    d.json(&["entry", "edit", "guitar", "--notes-dir", "~/repos/guitar/notes"]);
    let error = d.fails(&["note", "guitar"], 1);
    assert_eq!(error["error"]["code"], "notes_dir_missing");
    assert!(error["error"]["message"].as_str().unwrap().contains("repos/guitar/notes"));
    assert!(!d.dir.join("repos").exists());
    // The per-device override wins over the synced path.
    std::fs::create_dir_all(d.dir.join("elsewhere")).unwrap();
    d.configure(&format!("[notes.dirs]\nguitar = \"{}\"\n", d.dir.join("elsewhere").display()));
    assert!(d.json(&["note", "guitar", "--path"])["path"].as_str().unwrap().contains("/elsewhere/2026-11-27.md"));
}

#[test]
fn completions_include_entry_names() {
    let d = Device::new(None);
    d.json(&["entry", "add", "kubernetes in action book"]);
    d.json(&["entry", "add", "guitar"]);
    let script = String::from_utf8(d.run(&["completions", "fish"]).stdout).unwrap();
    assert!(script.contains("complete") && script.contains("snip"), "{script}");
    let output = d.command(&["--", "snip", "start", "ku"]).env("COMPLETE", "fish").output().unwrap();
    let candidates = String::from_utf8(output.stdout).unwrap();
    assert!(candidates.contains("kubernetes-in-action-book"), "{candidates}");
    assert!(!candidates.contains("guitar"));
}

/// A snip-server on a free local port, in this process.
fn server(token: &str) -> String {
    let (sender, receiver) = std::sync::mpsc::channel();
    let token = token.to_string();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            sender.send(listener.local_addr().unwrap()).unwrap();
            let relay = snip_core::relay::Relay::memory().unwrap();
            axum::serve(listener, snip_server::app(relay, token)).await.unwrap();
        });
    });
    format!("http://{}", receiver.recv().unwrap())
}

#[test]
fn two_devices_sync_through_the_server() {
    let url = server("secret");
    assert_eq!(ureq::get(&format!("{url}/healthz")).call().unwrap().into_string().unwrap(), "ok\n");

    let (laptop, desktop) = (Device::new(None), Device::new(None));
    // The laptop keeps its token in a file, the desktop gets it from the environment.
    std::fs::write(laptop.dir.join("token"), "secret\n").unwrap();
    laptop.configure(&format!("[server]\nurl = \"{url}\"\ntoken_file = \"~/token\"\n"));
    desktop.configure(&format!("[server]\nurl = \"{url}/\"\n"));
    let on_desktop = |args: &[&str]| {
        let output = desktop.command(args).env("SNIP_TOKEN", "secret").output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };

    // A mutating command leaves a detached sync behind; wait for it to land.
    laptop.json(&["start", "guitar", "--create"]);
    let mut pulled = 0;
    for _ in 0..100 {
        pulled = on_desktop(&["sync", "--json"])["pulled"].as_i64().unwrap();
        if pulled > 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(pulled, 3, "entry, interval and state");
    let status = on_desktop(&["status", "--json"]);
    assert_eq!((status["state"].as_str(), status["entry"]["slug"].as_str()), (Some("running"), Some("guitar")));
    assert!(status["last_sync_at"].is_string() && status["last_sync_error"].is_null());

    // The desktop stops it; the laptop hears about it on its next sync.
    let output = desktop.command(&["stop"]).env("SNIP_TOKEN", "secret").env("SNIP_NO_AUTOSYNC", "1").output().unwrap();
    assert!(output.status.success());
    assert_eq!(on_desktop(&["sync", "--json"])["pushed"], 2);
    assert_eq!(laptop.json(&["sync"])["pulled"], 2);
    assert_eq!(laptop.json(&["status"])["state"], "idle");

    // A wrong token is exit code 3, and `status` remembers the failure without touching the network.
    let output = desktop.command(&["sync", "--json"]).env("SNIP_TOKEN", "wrong").output().unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&output.stderr).contains("wrong bearer token"));
    let status = on_desktop(&["status", "--json"]);
    assert!(status["last_sync_error"].as_str().unwrap().contains("wrong bearer token"));

    // So is a server that is not there.
    let offline = Device::new(None);
    offline.configure("[server]\nurl = \"http://127.0.0.1:9\"\ntoken = \"secret\"\n");
    let output = offline.run(&["sync"]);
    assert_eq!(output.status.code(), Some(3));
    // A token in a config file others can read is worth a warning.
    assert!(String::from_utf8_lossy(&output.stderr).contains("readable by other users"));
}

#[test]
fn the_server_speaks_gzip_and_refuses_strangers() {
    let url = server("secret");
    let sync = format!("{url}/v1/sync");
    let body = r#"{"protocol":1,"device_id":"test","cursor":0,"changes":[]}"#;
    let status = |result: Result<ureq::Response, ureq::Error>| match result {
        Ok(response) => (response.status(), response.into_string().unwrap()),
        Err(ureq::Error::Status(code, response)) => (code, response.into_string().unwrap()),
        Err(e) => panic!("{e}"),
    };
    assert_eq!(status(ureq::post(&sync).send_string(body)).0, 401);
    assert_eq!(status(ureq::post(&sync).set("authorization", "Bearer secre").send_string(body)).0, 401);
    let (code, text) = status(ureq::post(&sync).set("authorization", "Bearer secret").send_string(body));
    assert_eq!(code, 200);
    assert!(text.starts_with(r#"{"cursor":0,"changes":[],"epoch":""#), "{text}");
    let newer = body.replace("\"protocol\":1", "\"protocol\":2");
    let (code, text) = status(ureq::post(&sync).set("authorization", "Bearer secret").send_string(&newer));
    assert_eq!(code, 400);
    assert!(text.contains("upgrade_server"), "{text}");
    let (code, _) = status(ureq::post(&sync).set("authorization", "Bearer secret").send_string("{"));
    assert_eq!(code, 400);
}
