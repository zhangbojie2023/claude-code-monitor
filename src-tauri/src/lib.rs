use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use notify::{Config, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager, WebviewWindow};

const STATE_REPORTER_SH: &str = include_str!("../../hooks/state-reporter.sh");
const HOOKS_TEMPLATE: &str = include_str!("../../claude-settings-hooks.json");

const STARTUP_WINDOW: Duration = Duration::from_secs(3);
const STATE_FRESH_SECS: u64 = 60;
const HOLD_ERROR_SECS: u64 = 3;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SessionState {
    pub session_id: String,
    pub pid: u32,
    pub cwd: String,
    pub project_name: String,
    pub started_at: u64,
    pub updated_at: u64,
    pub status: String,
    pub last_message: String,
    pub kind: String,
    pub entrypoint: String,
}

#[derive(Deserialize, Debug)]
struct ClaudeSession {
    pid: u32,
    #[serde(rename = "sessionId")]
    session_id: String,
    cwd: String,
    #[serde(rename = "startedAt")]
    started_at: u64,
    #[serde(rename = "updatedAt")]
    #[allow(dead_code)]
    updated_at: u64,
    #[serde(default)]
    status: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    entrypoint: String,
}

#[derive(Deserialize, Debug)]
struct HookState {
    #[serde(rename = "session_id")]
    session_id: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    ts: f64,
}

/// Tracks a session that should remain visible after removal (e.g. error).
#[derive(Clone, Debug)]
struct HeldSession {
    data: SessionState,
    until: u64, // unix millis
}

/// Per-session and global log writer.
struct LogWriter {
    global: BufWriter<File>,
    sessions: HashMap<String, BufWriter<File>>,
    logs_dir: PathBuf,
}

impl LogWriter {
    fn new(logs_dir: PathBuf) -> Self {
        std::fs::create_dir_all(&logs_dir).ok();
        let global_path = logs_dir.join("monitor.log");
        let global = BufWriter::new(
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&global_path)
                .expect("failed to open monitor.log"),
        );
        Self {
            global,
            sessions: HashMap::new(),
            logs_dir,
        }
    }

    fn global(&mut self, level: &str, msg: &str) {
        let local: chrono::DateTime<chrono::Local> = SystemTime::now().into();
        let _ = writeln!(
            self.global,
            "[{}] [{}] {}",
            local.format("%Y-%m-%d %H:%M:%S"),
            level,
            msg
        );
        let _ = self.global.flush();
    }

    fn session(&mut self, sid: &str, level: &str, msg: &str) {
        if !self.sessions.contains_key(sid) {
            let path = self.logs_dir.join(format!("{}.log", sid));
            let file = BufWriter::new(
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .unwrap_or_else(|e| panic!("failed to open {}.log: {}", sid, e)),
            );
            self.sessions.insert(sid.to_string(), file);
        }
        let writer = self.sessions.get_mut(sid).unwrap();
        let local: chrono::DateTime<chrono::Local> = SystemTime::now().into();
        let _ = writeln!(
            writer,
            "[{}] [{}] {}",
            local.format("%Y-%m-%d %H:%M:%S"),
            level,
            msg
        );
        let _ = writer.flush();
    }
}

/// Shared state carried across polling cycles for lifecycle detection and hook dedup.
struct SharedState {
    held: HashMap<String, HeldSession>,
    prev_sids: HashSet<String>,
    last_hook_ts: HashMap<String, f64>,
}

impl SharedState {
    fn new() -> Self {
        Self {
            held: HashMap::new(),
            prev_sids: HashSet::new(),
            last_hook_ts: HashMap::new(),
        }
    }
}

fn home_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home)
}

fn claude_sessions_dir() -> PathBuf {
    home_dir().join(".claude").join("sessions")
}

fn monitor_states_dir() -> PathBuf {
    home_dir().join(".claude-monitor").join("states")
}

fn monitor_logs_dir() -> PathBuf {
    home_dir().join(".claude-monitor").join("logs")
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn now_secs_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn default_message(status: &str) -> String {
    match status {
        "startup" => "Session started".to_string(),
        "running" => "Running".to_string(),
        "waiting" => "Waiting for input".to_string(),
        "error" => "Error".to_string(),
        _ => status.to_string(),
    }
}

fn read_claude_sessions() -> Vec<ClaudeSession> {
    let dir = claude_sessions_dir();
    let mut out = Vec::new();
    let rd = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(_) => return out,
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let content = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(_) => continue,
        };
        match serde_json::from_str::<ClaudeSession>(&content) {
            Ok(s) => out.push(s),
            Err(e) => eprintln!("[WARN] skip claude session {}: {}", path.display(), e),
        }
    }
    out
}

fn read_hook_states() -> HashMap<String, HookState> {
    let dir = monitor_states_dir();
    let mut map = HashMap::new();
    let rd = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(_) => return map,
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let content = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(_) => continue,
        };
        match serde_json::from_str::<HookState>(&content) {
            Ok(s) => {
                map.insert(s.session_id.clone(), s);
            }
            Err(e) => eprintln!("[WARN] skip hook state {}: {}", path.display(), e),
        }
    }
    map
}

fn build_sessions(state: &mut SharedState, logger: &mut LogWriter) -> Vec<SessionState> {
    let claude_sessions = read_claude_sessions();
    let hook_states = read_hook_states();
    let now_ms = now_millis();
    let now_s = now_secs_f64();

    let mut active_sids: HashMap<String, &ClaudeSession> = HashMap::new();
    for cs in &claude_sessions {
        if cs.kind != "interactive" || cs.entrypoint != "cli" {
            continue;
        }
        active_sids.insert(cs.session_id.clone(), cs);
    }

    let mut out: Vec<SessionState> = Vec::new();

    // Build state for each active session.
    for cs in &claude_sessions {
        if cs.kind != "interactive" || cs.entrypoint != "cli" {
            continue;
        }

        let project_name = std::path::Path::new(&cs.cwd)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown")
            .to_string();

        let (status, message, updated_at) = match hook_states.get(&cs.session_id) {
            Some(hs) if (now_s - hs.ts) < STATE_FRESH_SECS as f64 => {
                // "remove" → don't include in output, clean up file.
                if hs.status == "remove" {
                    let p = monitor_states_dir().join(format!("{}.json", cs.session_id));
                    let _ = std::fs::remove_file(&p);
                    continue;
                }

                // Hook says running but Claude is no longer busy → hook is stale,
                // likely due to Ctrl+C interrupt (Stop hook doesn't fire on interrupt).
                if hs.status == "running" && cs.status != "busy" {
                    ("waiting".to_string(), default_message("waiting"), now_ms)
                }
                // startup past 3s → degrade to waiting.
                else if hs.status == "startup"
                    && (now_ms.saturating_sub(cs.started_at)) > STARTUP_WINDOW.as_millis() as u64
                {
                    ("waiting".to_string(), default_message("waiting"), now_ms)
                } else {
                    let msg = if hs.message.is_empty() {
                        default_message(&hs.status)
                    } else {
                        hs.message.clone()
                    };
                    (hs.status.clone(), msg, (hs.ts * 1000.0) as u64)
                }
            }
            // No fresh hook → default to waiting.
            _ => ("waiting".to_string(), default_message("waiting"), now_ms),
        };

        let session = SessionState {
            session_id: cs.session_id.clone(),
            pid: cs.pid,
            cwd: cs.cwd.clone(),
            project_name,
            started_at: cs.started_at,
            updated_at,
            status,
            last_message: message,
            kind: cs.kind.clone(),
            entrypoint: cs.entrypoint.clone(),
        };

        // Hold error sessions briefly visible.
        if session.status == "error" && !state.held.contains_key(&cs.session_id) {
            logger.session(&cs.session_id, "INFO", "held (error, expires in 3s)");
            state.held.insert(
                cs.session_id.clone(),
                HeldSession {
                    data: session.clone(),
                    until: now_ms + HOLD_ERROR_SECS * 1000,
                },
            );
        } else if session.status != "error" {
            state.held.remove(&cs.session_id);
        }

        out.push(session);
    }

    // Add held sessions that haven't expired yet.
    let mut to_remove: Vec<String> = Vec::new();
    for (sid, h) in state.held.iter() {
        if active_sids.contains_key(sid) {
            continue; // still active, skip
        }
        if now_ms > h.until {
            to_remove.push(sid.clone());
        } else {
            out.push(h.data.clone());
        }
    }
    for sid in &to_remove {
        logger.session(sid, "INFO", "hold expired, removed");
        state.held.remove(sid);
        let p = monitor_states_dir().join(format!("{}.json", sid));
        let _ = std::fs::remove_file(&p);
    }

    // Cleanup orphan state files (no active session, older than grace).
    for entry in std::fs::read_dir(monitor_states_dir()).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let stem = match path.file_stem().and_then(|s| s.to_str()) {
            Some(s) => s.to_string(),
            None => continue,
        };
        if active_sids.contains_key(&stem) {
            continue;
        }
        if let Ok(mtime) = std::fs::metadata(&path).and_then(|m| m.modified()) {
            if let Ok(age) = SystemTime::now().duration_since(mtime) {
                if age > Duration::from_secs(STATE_FRESH_SECS) {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }

    // Detect session lifecycle events.
    let current_sids: HashSet<String> = out.iter().map(|s| s.session_id.clone()).collect();

    // New sessions.
    for sid in current_sids.difference(&state.prev_sids) {
        if let Some(cs) = active_sids.get(sid) {
            logger.session(
                sid,
                "INFO",
                &format!("session created pid={} cwd={}", cs.pid, cs.cwd),
            );
        }
    }

    // Removed sessions (not held).
    for sid in state.prev_sids.difference(&current_sids) {
        if !state.held.contains_key(sid) {
            logger.session(sid, "INFO", "session removed");
        }
    }

    state.prev_sids = current_sids;

    out.sort_by(|a, b| a.started_at.cmp(&b.started_at));
    out
}

#[tauri::command]
fn list_sessions() -> Vec<SessionState> {
    let mut state = SharedState::new();
    let logs_dir = monitor_logs_dir();
    let mut logger = LogWriter::new(logs_dir);
    build_sessions(&mut state, &mut logger)
}

fn start_watcher(
    window: WebviewWindow,
    dir: PathBuf,
    state: Arc<std::sync::Mutex<SharedState>>,
    logger: Arc<std::sync::Mutex<LogWriter>>,
    is_states_dir: bool,
) {
    std::thread::spawn(move || {
        let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
        let mut watcher = match RecommendedWatcher::new(tx, Config::default()) {
            Ok(w) => w,
            Err(e) => {
                let mut lock = logger.lock().unwrap();
                lock.global("ERROR", &format!("watcher init failed for {}: {}", dir.display(), e));
                return;
            }
        };

        if let Err(e) = watcher.watch(&dir, RecursiveMode::NonRecursive) {
            let mut lock = logger.lock().unwrap();
            lock.global("ERROR", &format!("watch {} failed: {}", dir.display(), e));
            return;
        }
        {
            let mut lock = logger.lock().unwrap();
            lock.global("INFO", &format!("watching {}", dir.display()));
        }

        loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Ok(event)) => {
                    let relevant = matches!(
                        event.kind,
                        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
                    );
                    if !relevant {
                        continue;
                    }

                    // Log hook events from states directory.
                    if is_states_dir {
                        for path in &event.paths {
                            if path.extension().and_then(|s| s.to_str()) == Some("json") {
                                if let Ok(content) = std::fs::read_to_string(path) {
                                    if let Ok(hs) = serde_json::from_str::<HookState>(&content) {
                                        let mut lock = logger.lock().unwrap();
                                        // Dedup by timestamp.
                                        let skip = state
                                            .lock()
                                            .ok()
                                            .and_then(|s| {
                                                s.last_hook_ts
                                                    .get(&hs.session_id)
                                                    .map(|prev| (*prev - hs.ts).abs() < 0.001)
                                            })
                                            .unwrap_or(false);
                                        if !skip {
                                            let msg = if hs.message.is_empty() {
                                                format!("hook_event status={}", hs.status)
                                            } else {
                                                format!(
                                                    "hook_event status={} message=\"{}\"",
                                                    hs.status, hs.message
                                                )
                                            };
                                            lock.session(&hs.session_id, "INFO", &msg);
                                            if let Ok(mut s) = state.lock() {
                                                s.last_hook_ts
                                                    .insert(hs.session_id.clone(), hs.ts);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    let mut lock = state.lock().unwrap();
                    let mut llock = logger.lock().unwrap();
                    let sessions = build_sessions(&mut lock, &mut llock);
                    drop(lock);
                    drop(llock);
                    if let Err(e) = window.emit("session-update-all", &sessions) {
                        let mut lock = logger.lock().unwrap();
                        lock.global("WARN", &format!("emit failed: {}", e));
                    }
                }
                Ok(Err(e)) => {
                    let mut lock = logger.lock().unwrap();
                    lock.global("WARN", &format!("watch err on {}: {}", dir.display(), e));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let mut lock = state.lock().unwrap();
                    let mut llock = logger.lock().unwrap();
                    let sessions = build_sessions(&mut lock, &mut llock);
                    drop(lock);
                    drop(llock);
                    if let Err(e) = window.emit("session-update-all", &sessions) {
                        let mut lock = logger.lock().unwrap();
                        lock.global("WARN", &format!("emit failed: {}", e));
                    }
                }
                Err(e) => {
                    let mut lock = logger.lock().unwrap();
                    lock.global("ERROR", &format!("channel closed on {}: {}", dir.display(), e));
                    break;
                }
            }
        }
    });
}

fn ensure_hooks_installed(logger: &mut LogWriter) {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let home = home_dir();
    let hooks_dir = home.join(".claude").join("hooks");
    let script_path = hooks_dir.join("state-reporter.sh");
    let settings_path = home.join(".claude").join("settings.json");

    if let Err(e) = fs::create_dir_all(&hooks_dir) {
        logger.global("WARN", &format!("create hooks dir failed: {}", e));
        return;
    }

    // 1. Deploy state-reporter.sh. Always overwrite.
    if script_path.exists() {
        let bak = script_path.with_extension("sh.bak");
        if let Err(e) = fs::copy(&script_path, &bak) {
            logger.global("WARN", &format!("backup state-reporter.sh failed: {}", e));
        } else {
            logger.global(
                "INFO",
                &format!(
                    "backed up {} -> {}",
                    script_path.display(),
                    bak.display()
                ),
            );
        }
    }
    if let Err(e) = fs::write(&script_path, STATE_REPORTER_SH) {
        logger.global("WARN", &format!("write state-reporter.sh failed: {}", e));
    } else if let Err(e) =
        fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755))
    {
        logger.global("WARN", &format!("chmod state-reporter.sh failed: {}", e));
    } else {
        logger.global("INFO", &format!("installed {}", script_path.display()));
    }

    // 2. Install/refresh our hooks in settings.json, preserving user's other hooks.
    let our_template: serde_json::Value = match serde_json::from_str(HOOKS_TEMPLATE) {
        Ok(v) => v,
        Err(e) => {
            logger.global(
                "ERROR",
                &format!("embedded hooks template parse failed: {}", e),
            );
            return;
        }
    };

    if !settings_path.exists() {
        if let Err(e) = fs::write(&settings_path, HOOKS_TEMPLATE) {
            logger.global("WARN", &format!("write settings.json failed: {}", e));
        } else {
            logger.global("INFO", &format!("created {}", settings_path.display()));
        }
        return;
    }

    let existing_str = match fs::read_to_string(&settings_path) {
        Ok(s) => s,
        Err(e) => {
            logger.global("WARN", &format!("read settings.json failed: {}", e));
            return;
        }
    };
    let mut existing: serde_json::Value = match serde_json::from_str(&existing_str) {
        Ok(v) => v,
        Err(e) => {
            logger.global(
                "WARN",
                &format!("settings.json malformed ({}); skip merge", e),
            );
            return;
        }
    };

    // Backup before modifying.
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let bak = settings_path.with_extension(format!("json.bak.{}", ts));
    let _ = fs::copy(&settings_path, &bak);

    // Remove any existing state-reporter hooks from ALL event types,
    // then add our current template hooks.
    let hooks_obj = existing
        .as_object_mut()
        .expect("settings.json must be object")
        .entry("hooks".to_string())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()))
        .as_object_mut()
        .expect("hooks must be object");

    // Strip all existing state-reporter hooks from every event type.
    // Hook entries have nested structure: [{ "hooks": [{"command": "..."}], "matcher?": "..." }]
    for (_, entries) in hooks_obj.iter_mut() {
        if let Some(arr) = entries.as_array_mut() {
            arr.retain(|e| {
                if let Some(inner_hooks) = e.get("hooks").and_then(|h| h.as_array()) {
                    let has_reporter = inner_hooks.iter().any(|h| {
                        h.get("command")
                            .and_then(|c| c.as_str())
                            .map(|s| s.contains("state-reporter.sh"))
                            .unwrap_or(false)
                    });
                    !has_reporter
                } else {
                    true
                }
            });
        }
    }

    // Add our template hooks.
    if let Some(our_hooks) = our_template.get("hooks").and_then(|v| v.as_object()) {
        for (et, entries) in our_hooks {
            let existing_arr = hooks_obj
                .entry(et.clone())
                .or_insert_with(|| serde_json::Value::Array(Vec::new()))
                .as_array_mut()
                .expect("hook entry must be array");
            if let Some(our_arr) = entries.as_array() {
                existing_arr.extend(our_arr.iter().cloned());
            }
        }
    }

    // Write atomically.
    let serialized = serde_json::to_string_pretty(&existing).unwrap_or_else(|_| "{}".into());
    let tmp = settings_path.with_extension("json.tmp");
    if fs::write(&tmp, &serialized).is_ok() {
        if let Err(e) = fs::rename(&tmp, &settings_path) {
            logger.global("WARN", &format!("rename settings.json failed: {}", e));
            return;
        }
        logger.global(
            "INFO",
            &format!(
                "installed state-reporter hooks into {}",
                settings_path.display()
            ),
        );
    } else {
        logger.global("WARN", "write settings.json.tmp failed");
    }
}

fn migrate_legacy_state(logger: &mut LogWriter) {
    let old_dir = home_dir().join(".claude-monitor").join("sessions");
    if old_dir.exists() {
        match std::fs::remove_dir_all(&old_dir) {
            Ok(_) => logger.global("INFO", &format!("removed legacy state dir {}", old_dir.display())),
            Err(e) => logger.global("WARN", &format!("remove legacy {}: {}", old_dir.display(), e)),
        }
    }

    let states_dir = monitor_states_dir();
    if let Err(e) = std::fs::create_dir_all(&states_dir) {
        logger.global("WARN", &format!("create states dir failed: {}", e));
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let logs_dir = monitor_logs_dir();
    let mut logger = LogWriter::new(logs_dir);

    migrate_legacy_state(&mut logger);
    ensure_hooks_installed(&mut logger);

    let shared_state: Arc<std::sync::Mutex<SharedState>> =
        Arc::new(std::sync::Mutex::new(SharedState::new()));
    let shared_logger: Arc<std::sync::Mutex<LogWriter>> =
        Arc::new(std::sync::Mutex::new(logger));

    let claude_dir = claude_sessions_dir();
    if let Err(e) = std::fs::create_dir_all(&claude_dir) {
        let mut lock = shared_logger.lock().unwrap();
        lock.global("WARN", &format!("create claude sessions dir failed: {}", e));
    }
    let states_dir = monitor_states_dir();
    if let Err(e) = std::fs::create_dir_all(&states_dir) {
        let mut lock = shared_logger.lock().unwrap();
        lock.global("WARN", &format!("create states dir failed: {}", e));
    }

    tauri::Builder::default()
        .setup(move |app| {
            if let Some(window) = app.get_webview_window("main") {
                start_watcher(
                    window.clone(),
                    claude_dir.clone(),
                    Arc::clone(&shared_state),
                    Arc::clone(&shared_logger),
                    false,
                );
                start_watcher(
                    window,
                    states_dir.clone(),
                    Arc::clone(&shared_state),
                    Arc::clone(&shared_logger),
                    true,
                );
            } else {
                let mut lock = shared_logger.lock().unwrap();
                lock.global("WARN", "main window not found");
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![list_sessions])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
