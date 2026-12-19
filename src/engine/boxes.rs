//! Boxes: one sealed box per chat, running Claude Code.
//!
//! A box is *awake* while its helper runs and *asleep* otherwise. Its folder
//! (`DATA_DIR/boxes/<chat>/`) keeps the project (`work/`), Claude's home with
//! the conversation (`home/`), `meta.json` and the event log
//! (`events.jsonl`), so a sleeping chat wakes up where it left off
//! (`claude --resume`).

use super::{Engine, github, proxy, tools, write_private};
use crate::proto::Limits;
use crate::sandbox::{self, BoxSpec};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{Mutex, broadcast, mpsc};

/// Longest text kept from one tool result or message; the rest is cut.
const MAX_TEXT: usize = 20_000;

const SYSTEM_PROMPT: &str = "You are working inside Workshop, a sealed box on the user's own server. \
/work holds the project (or nothing, if this chat has no repository). The internet works through a \
proxy (already set in HTTPS_PROXY), but the user's server, other websites and home network are \
unreachable on purpose, and you have no GitHub token here. You can't install system packages; install \
tools into your home folder instead (rustup, npm, pip --user). When you finish a piece of work, commit \
it to the current git branch with a clear message. Never try to push: the user publishes your branch \
as a pull request with the Publish button. Memory and processor time are limited, so prefer focused \
builds and tests over full rebuilds.";

#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Meta {
    #[serde(default)]
    pub repo: Option<String>,
    /// The branch Claude works on (`workshop/<id>`).
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub default_branch: Option<String>,
    /// Claude's session, for `--resume`.
    #[serde(default)]
    pub session: Option<String>,
}

#[derive(PartialEq, Clone, Copy)]
enum Phase {
    Asleep,
    Starting,
    Awake,
}

struct Inner {
    phase: Phase,
    stdin: Option<ChildStdin>,
    /// The helper's process id while awake.
    pid: Option<u32>,
    pending: Vec<String>,
    busy: bool,
    last_active: Instant,
    limits: Limits,
    /// Why the box is being stopped on purpose (shown instead of an error).
    stop_reason: Option<String>,
}

pub struct BoxState {
    pub id: String,
    pub dir: PathBuf,
    log: Mutex<u64>,
    pub tx: broadcast::Sender<Value>,
    inner: Mutex<Inner>,
}

impl BoxState {
    pub async fn is_awake(&self) -> bool {
        self.inner.lock().await.phase != Phase::Asleep
    }

    fn events_file(&self) -> PathBuf {
        self.dir.join("events.jsonl")
    }

    pub fn load_meta(&self) -> Meta {
        std::fs::read(self.dir.join("meta.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save_meta(&self, m: &Meta) {
        if let Ok(b) = serde_json::to_vec_pretty(m)
            && let Err(e) = write_private(&self.dir.join("meta.json"), &b)
        {
            eprintln!("box {}: couldn't save meta.json: {e}", self.id);
        }
    }

    /// Append an event to the log and send it to everyone watching.
    pub async fn emit(&self, kind: &str, extra: Value) {
        let mut next = self.log.lock().await;
        let t = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        let mut ev = json!({ "n": *next, "t": t, "kind": kind });
        if let (Some(obj), Value::Object(more)) = (ev.as_object_mut(), extra) {
            obj.extend(more);
        }
        if self.dir.exists() {
            use std::io::Write;
            let line = format!("{ev}\n");
            let written = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.events_file())
                .and_then(|mut f| f.write_all(line.as_bytes()));
            if let Err(e) = written {
                eprintln!("box {}: couldn't write an event: {e}", self.id);
            }
        }
        *next += 1;
        let _ = self.tx.send(ev);
    }

    pub async fn status(&self, state: &str, message: &str) {
        self.emit("status", json!({ "state": state, "message": message })).await;
    }
}

/// The box for a chat, loaded from disk the first time.
pub async fn get(e: &Engine, id: &str) -> Arc<BoxState> {
    let mut map = e.boxes.lock().await;
    if let Some(b) = map.get(id) {
        return b.clone();
    }
    let dir = e.boxes_dir().join(id);
    let next = std::fs::read_to_string(dir.join("events.jsonl"))
        .ok()
        .and_then(|s| s.lines().rev().find_map(|l| serde_json::from_str::<Value>(l).ok()))
        .and_then(|v| v["n"].as_u64())
        .map(|n| n + 1)
        .unwrap_or(0);
    let (tx, _) = broadcast::channel(512);
    let b = Arc::new(BoxState {
        id: id.to_string(),
        dir,
        log: Mutex::new(next),
        tx,
        inner: Mutex::new(Inner {
            phase: Phase::Asleep,
            stdin: None,
            pid: None,
            pending: Vec::new(),
            busy: false,
            last_active: Instant::now(),
            limits: Limits::default(),
            stop_reason: None,
        }),
    });
    map.insert(id.to_string(), b.clone());
    b
}

fn user_line(text: &str) -> String {
    let msg = json!({
        "type": "user",
        "message": { "role": "user", "content": [{ "type": "text", "text": text }] }
    });
    format!("{msg}\n")
}

pub async fn send(e: &Arc<Engine>, id: &str, text: String, repo: Option<String>, limits: Limits) -> Result<(), String> {
    let b = get(e, id).await;
    for sub in ["work", "home"] {
        std::fs::create_dir_all(b.dir.join(sub)).map_err(|err| format!("Couldn't create the box's folder: {err}"))?;
    }
    b.emit("user", json!({ "text": text })).await;

    let mut inner = b.inner.lock().await;
    inner.limits = limits;
    inner.last_active = Instant::now();
    match inner.phase {
        Phase::Awake => {
            let line = user_line(&text);
            let ok = match inner.stdin.as_mut() {
                Some(stdin) => stdin.write_all(line.as_bytes()).await.is_ok() && stdin.flush().await.is_ok(),
                None => false,
            };
            if !ok {
                // The box is shutting down; it will be woken again for this message.
                inner.pending.push(text);
                return Ok(());
            }
            inner.busy = true;
            drop(inner);
            b.status("working", "").await;
        }
        Phase::Starting => inner.pending.push(text),
        Phase::Asleep => {
            inner.pending.push(text);
            inner.phase = Phase::Starting;
            inner.stop_reason = None;
            drop(inner);
            let (e, b) = (e.clone(), b.clone());
            tokio::spawn(async move { wake(e, b, repo).await });
        }
    }
    Ok(())
}

async fn take_slot(e: &Engine, b: &BoxState, max: u32) {
    let mut told = false;
    loop {
        let notified = e.slot_freed.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        {
            let mut running = e.running.lock().await;
            if *running < max as usize {
                *running += 1;
                return;
            }
        }
        if !told {
            b.status("queued", "Waiting for another box to finish.").await;
            told = true;
        }
        notified.await;
    }
}

async fn free_slot(e: &Engine) {
    let mut running = e.running.lock().await;
    *running = running.saturating_sub(1);
    drop(running);
    e.slot_freed.notify_waiters();
}

async fn fail_start(e: &Engine, b: &BoxState, msg: String) {
    {
        let mut inner = b.inner.lock().await;
        inner.phase = Phase::Asleep;
        inner.pending.clear();
        inner.busy = false;
    }
    free_slot(e).await;
    b.status("error", &msg).await;
}

async fn stopped_while_starting(b: &BoxState) -> bool {
    b.inner.lock().await.stop_reason.is_some()
}

/// The processor threads a box may use: the last `n` of the machine's.
fn pick_cpus(cpus: f32) -> Vec<usize> {
    let total = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let n = (cpus.ceil() as usize).clamp(1, total);
    (total - n..total).collect()
}

/// Everything the box's command gets as its environment.
fn box_env(token: &str, tools: &tools::Tools) -> Vec<(String, String)> {
    let proxy = format!("http://127.0.0.1:{}", sandbox::PROXY_PORT);
    let mut path = vec![
        "/home/box/.cargo/bin".to_string(),
        "/home/box/.local/bin".to_string(),
        "/home/box/.npm-global/bin".to_string(),
    ];
    if let Some(node) = tools::node_bin_dir() {
        path.push(node.display().to_string());
    }
    path.push(tools.dir.join("node_modules/.bin").display().to_string());
    path.extend(["/usr/local/bin", "/usr/bin", "/bin"].map(String::from));
    let token_var = if token.starts_with("sk-ant-oat") { "CLAUDE_CODE_OAUTH_TOKEN" } else { "ANTHROPIC_API_KEY" };
    let mut env: Vec<(String, String)> = vec![
        ("PATH", path.join(":")),
        ("HOME", "/home/box".into()),
        ("USER", "box".into()),
        ("LOGNAME", "box".into()),
        ("SHELL", "/bin/bash".into()),
        ("LANG", "C.UTF-8".into()),
        ("TERM", "dumb".into()),
        ("TMPDIR", "/tmp".into()),
        ("HTTPS_PROXY", proxy.clone()),
        ("HTTP_PROXY", proxy.clone()),
        ("https_proxy", proxy.clone()),
        ("http_proxy", proxy),
        ("NO_PROXY", "localhost,127.0.0.1,::1".into()),
        ("no_proxy", "localhost,127.0.0.1,::1".into()),
        ("NODE_USE_ENV_PROXY", "1".into()),
        ("DISABLE_AUTOUPDATER", "1".into()),
        ("NPM_CONFIG_PREFIX", "/home/box/.npm-global".into()),
        ("npm_config_update_notifier", "false".into()),
        ("CARGO_TERM_COLOR", "never".into()),
        ("GIT_AUTHOR_NAME", "Claude".into()),
        ("GIT_AUTHOR_EMAIL", "noreply@anthropic.com".into()),
        ("GIT_COMMITTER_NAME", "Claude".into()),
        ("GIT_COMMITTER_EMAIL", "noreply@anthropic.com".into()),
        (token_var, token.to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    env.sort();
    env
}

/// What to run as a box: the spec plus the helper command around it.
pub fn spec_for(e: &Engine, b: &BoxState, l: &Limits, argv: Vec<String>, env: Vec<(String, String)>) -> BoxSpec {
    let mut read_only = vec![e.tools.dir.clone()];
    if let Some(p) = tools::node_prefix() {
        read_only.push(p);
    }
    BoxSpec {
        work: b.dir.join("work"),
        home: b.dir.join("home"),
        read_only,
        proxy_socket: b.dir.join("proxy.sock"),
        cpus: pick_cpus(l.cpus),
        tmp_mb: 1024,
        share_proc: false,
        env,
        argv,
    }
}

pub fn helper(spec: &BoxSpec) -> Result<Command, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Couldn't find Workshop's own program: {e}"))?;
    let mut c = Command::new(exe);
    c.arg("__box")
        .env_clear()
        .env(sandbox::SPEC_VAR, serde_json::to_string(spec).map_err(|e| e.to_string())?)
        .kill_on_drop(true);
    Ok(c)
}

/// Wake a sleeping box: wait for a slot, install Claude Code and clone the
/// project the first time, start the box and hand Claude the waiting messages.
async fn wake(e: Arc<Engine>, b: Arc<BoxState>, repo: Option<String>) {
    let limits = b.inner.lock().await.limits;
    take_slot(&e, &b, limits.max_parallel).await;
    if stopped_while_starting(&b).await {
        return fail_start(&e, &b, "Stopped before it started.".into()).await;
    }
    if let Some(problem) = e.sandbox_problem().await {
        return fail_start(&e, &b, problem).await;
    }

    if !e.tools.installed() {
        b.status("starting", "Installing Claude Code (first time only, a minute or two)…").await;
    }
    let claude = match e.tools.ensure().await {
        Ok(p) => p,
        Err(err) => return fail_start(&e, &b, err).await,
    };

    let mut meta = b.load_meta();
    if meta.repo.is_none()
        && let Some(r) = repo
    {
        b.status("cloning", &format!("Copying {r} from GitHub…")).await;
        let Some(token) = e.github_token().await else {
            return fail_start(&e, &b, "Connect GitHub first, in Settings.".into()).await;
        };
        match github::clone(&e, &token, &r, &b.dir.join("work"), &b.id).await {
            Ok((branch, default_branch)) => {
                meta.repo = Some(r);
                meta.branch = Some(branch);
                meta.default_branch = Some(default_branch);
                b.save_meta(&meta);
            }
            Err(err) => return fail_start(&e, &b, err).await,
        }
    }
    if stopped_while_starting(&b).await {
        return fail_start(&e, &b, "Stopped before it started.".into()).await;
    }

    b.status("starting", "Starting the box…").await;
    let Some(token) = e.claude_token().await else {
        return fail_start(&e, &b, "Connect your Claude account first, in Settings.".into()).await;
    };
    let proxy_task = match proxy::serve(&b.dir.join("proxy.sock")) {
        Ok(t) => t,
        Err(err) => return fail_start(&e, &b, format!("Couldn't open the box's internet connection: {err}")).await,
    };
    let mut argv = vec![
        claude.display().to_string(),
        "-p".into(),
        "--input-format=stream-json".into(),
        "--output-format=stream-json".into(),
        "--verbose".into(),
        "--dangerously-skip-permissions".into(),
        "--append-system-prompt".into(),
        SYSTEM_PROMPT.into(),
    ];
    if let Some(s) = &meta.session {
        argv.push("--resume".into());
        argv.push(s.clone());
    }
    let spec = spec_for(&e, &b, &limits, argv, box_env(&token, &e.tools));
    let mut cmd = match helper(&spec) {
        Ok(c) => c,
        Err(err) => {
            proxy_task.abort();
            return fail_start(&e, &b, err).await;
        }
    };
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            proxy_task.abort();
            return fail_start(&e, &b, format!("Couldn't start the box: {err}")).await;
        }
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let mut stdin = child.stdin.take();

    let pending = {
        let mut inner = b.inner.lock().await;
        inner.phase = Phase::Awake;
        inner.pid = child.id();
        inner.busy = true;
        inner.last_active = Instant::now();
        // Stopped in the moment between the last check and starting.
        if inner.stop_reason.is_some()
            && let Some(pid) = inner.pid
        {
            kill(pid);
        }
        std::mem::take(&mut inner.pending)
    };
    if let Some(s) = stdin.as_mut() {
        for text in &pending {
            let _ = s.write_all(user_line(text).as_bytes()).await;
        }
        let _ = s.flush().await;
    }
    b.inner.lock().await.stdin = stdin;
    b.status("working", "").await;

    let tail = Arc::new(std::sync::Mutex::new(VecDeque::<String>::new()));
    if let Some(err) = stderr {
        let tail = tail.clone();
        let (id, e2) = (b.id.clone(), e.clone());
        tokio::spawn(async move {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                if l == sandbox::SHARED_PROC_MARK {
                    e2.note_shared_proc();
                    continue;
                }
                eprintln!("box {id}: {l}");
                let mut t = tail.lock().unwrap();
                t.push_back(l);
                if t.len() > 12 {
                    t.pop_front();
                }
            }
        });
    }
    let reader = stdout.map(|out| {
        let b = b.clone();
        tokio::spawn(async move { read_claude(b, out).await })
    });

    let code = child.wait().await.ok().and_then(|s| s.code());
    if let Some(r) = reader {
        let _ = r.await;
    }
    proxy_task.abort();
    let _ = std::fs::remove_file(b.dir.join("proxy.sock"));
    let (reason, had_pending) = {
        let mut inner = b.inner.lock().await;
        inner.phase = Phase::Asleep;
        inner.stdin = None;
        inner.pid = None;
        inner.busy = false;
        (inner.stop_reason.take(), !inner.pending.is_empty())
    };
    free_slot(&e).await;
    match (reason, code) {
        (Some(r), _) => b.status("asleep", &r).await,
        (None, Some(0)) => b.status("asleep", "").await,
        (None, _) => {
            let t = tail.lock().unwrap().iter().cloned().collect::<Vec<_>>().join("\n");
            let msg = if t.is_empty() {
                "The box stopped unexpectedly. Send a message to start it again.".to_string()
            } else {
                format!("The box stopped unexpectedly. Send a message to start it again.\n\n{t}")
            };
            b.status("error", &msg).await;
        }
    }
    // A message arrived while it was shutting down: wake it again.
    if had_pending {
        let mut inner = b.inner.lock().await;
        if inner.phase == Phase::Asleep {
            inner.phase = Phase::Starting;
            drop(inner);
            Box::pin(wake(e, b, None)).await;
        }
    }
}

/// Cut long strings so one huge tool output can't fill the disk or the browser.
fn shorten(v: &mut Value) {
    match v {
        Value::String(s) if s.len() > MAX_TEXT => {
            let mut cut = MAX_TEXT;
            while !s.is_char_boundary(cut) {
                cut -= 1;
            }
            s.truncate(cut);
            s.push_str("\n… (shortened)");
        }
        Value::Array(a) => a.iter_mut().for_each(shorten),
        Value::Object(o) => o.values_mut().for_each(shorten),
        _ => {}
    }
}

async fn read_claude(b: Arc<BoxState>, out: tokio::process::ChildStdout) {
    let mut lines = BufReader::new(out).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(mut msg) = serde_json::from_str::<Value>(&line) else { continue };
        let kind = msg["type"].as_str().unwrap_or("").to_string();
        if kind == "system" && msg["subtype"] == "init" {
            if let Some(sid) = msg["session_id"].as_str() {
                let mut meta = b.load_meta();
                if meta.session.as_deref() != Some(sid) {
                    meta.session = Some(sid.to_string());
                    b.save_meta(&meta);
                }
            }
            continue;
        }
        shorten(&mut msg);
        b.emit("claude", json!({ "msg": msg })).await;
        if kind == "result" {
            {
                let mut inner = b.inner.lock().await;
                inner.busy = false;
                inner.last_active = Instant::now();
            }
            b.status("idle", "").await;
        }
    }
}

fn kill(pid: u32) {
    // SAFETY: sending a signal to our own child process.
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
}

/// Stop Claude and put the box to sleep; the chat can continue later.
pub async fn stop(e: &Engine, id: &str, reason: &str) {
    let b = get(e, id).await;
    let mut inner = b.inner.lock().await;
    inner.pending.clear();
    if inner.phase != Phase::Asleep {
        inner.stop_reason = Some(reason.to_string());
    }
    inner.stdin = None;
    // Killing the helper takes the whole box down with it (PR_SET_PDEATHSIG).
    if let Some(pid) = inner.pid {
        kill(pid);
    }
}

/// Stop the box (if awake) and wait until it is asleep.
pub async fn sleep_now(e: &Engine, id: &str, reason: &str) -> Result<(), String> {
    let b = get(e, id).await;
    if !b.is_awake().await {
        return Ok(());
    }
    stop(e, id, reason).await;
    for _ in 0..60 {
        if !b.is_awake().await {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Err("The box didn't stop in time. Try again in a moment.".into())
}

pub async fn delete(e: &Engine, id: &str) -> Result<(), String> {
    sleep_now(e, id, "Deleted.").await?;
    let b = get(e, id).await;
    if b.dir.exists() {
        let dir = b.dir.clone();
        // Make everything writable first: git keeps read-only object files.
        tokio::task::spawn_blocking(move || {
            make_writable(&dir);
            std::fs::remove_dir_all(&dir)
        })
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| format!("Couldn't delete the box's files: {err}"))?;
    }
    let _ = std::fs::remove_dir_all(e.data.join("publish").join(id));
    e.boxes.lock().await.remove(id);
    Ok(())
}

fn make_writable(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            make_writable(&entry.path());
        }
    }
}

/// Size of a folder in MB, without following links.
fn disk_mb(dir: &Path) -> u64 {
    fn walk(dir: &Path, total: &mut u64) {
        use std::os::unix::fs::MetadataExt;
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let Ok(m) = entry.metadata() else { continue };
            if m.is_dir() {
                walk(&entry.path(), total);
            } else {
                *total += m.blocks() * 512;
            }
        }
    }
    let mut total = 0;
    walk(dir, &mut total);
    total / (1024 * 1024)
}

/// Memory (resident) of a process and everything under it, in MB.
fn tree_rss_mb(root: u32) -> u64 {
    let page = 4096u64;
    let mut parent: HashMap<u32, u32> = HashMap::new();
    let mut rss: HashMap<u32, u64> = HashMap::new();
    let Ok(entries) = std::fs::read_dir("/proc") else { return 0 };
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
        // The command name may contain spaces; the fields after its ')' don't.
        let Some(after) = stat.rsplit_once(')').map(|(_, r)| r) else { continue };
        let fields: Vec<&str> = after.split_whitespace().collect();
        if let Some(ppid) = fields.get(1).and_then(|f| f.parse().ok()) {
            parent.insert(pid, ppid);
        }
        if let Some(pages) = fields.get(21).and_then(|f| f.parse::<u64>().ok()) {
            rss.insert(pid, pages * page);
        }
    }
    let mut total = 0;
    for (&pid, &bytes) in &rss {
        let mut p = pid;
        for _ in 0..64 {
            if p == root {
                total += bytes;
                break;
            }
            match parent.get(&p) {
                Some(&pp) if pp != p && pp != 0 => p = pp,
                _ => break,
            }
        }
    }
    total / (1024 * 1024)
}

/// Every 15 s: put idle boxes to sleep, and stop boxes over their memory or
/// (every minute) disk limit.
pub async fn housekeeping(e: Arc<Engine>) {
    let mut tick = tokio::time::interval(Duration::from_secs(15));
    let mut round: u64 = 0;
    loop {
        tick.tick().await;
        round += 1;
        let boxes: Vec<Arc<BoxState>> = e.boxes.lock().await.values().cloned().collect();
        for b in boxes {
            let (awake, idle_for, limits, busy, pid) = {
                let i = b.inner.lock().await;
                (i.phase == Phase::Awake, i.last_active.elapsed(), i.limits, i.busy, i.pid)
            };
            if !awake {
                continue;
            }
            if !busy && idle_for > Duration::from_secs(limits.idle_minutes as u64 * 60) {
                let mut i = b.inner.lock().await;
                i.stop_reason = Some(String::new());
                // Closing stdin ends Claude normally; the conversation is kept.
                i.stdin = None;
                continue;
            }
            if let Some(pid) = pid {
                let used = tokio::task::spawn_blocking(move || tree_rss_mb(pid)).await.unwrap_or(0);
                if used > limits.mem_mb as u64 {
                    let msg = format!(
                        "Stopped: this box used {:.1} GB of memory, more than its limit of {:.1} GB. \
                         Raise the limit in Settings or ask Claude for a lighter approach.",
                        used as f64 / 1024.0,
                        limits.mem_mb as f64 / 1024.0
                    );
                    stop(&e, &b.id, &msg).await;
                    continue;
                }
            }
            if round.is_multiple_of(4) {
                let dir = b.dir.clone();
                let used = tokio::task::spawn_blocking(move || disk_mb(&dir)).await.unwrap_or(0);
                if used > limits.disk_mb as u64 {
                    let msg = format!(
                        "Stopped: this box used {:.1} GB of disk, more than its limit of {:.1} GB. \
                         Raise the limit in Settings or ask Claude to clean up build files.",
                        used as f64 / 1024.0,
                        limits.disk_mb as f64 / 1024.0
                    );
                    stop(&e, &b.id, &msg).await;
                }
            }
        }
    }
}

/// The chat's events numbered `from` and up, then new ones as they happen.
pub async fn events(e: &Engine, id: &str, from: u64) -> mpsc::Receiver<Value> {
    let (out, rx) = mpsc::channel(256);
    let b = get(e, id).await;
    // Subscribe before reading the file so nothing falls in between.
    let mut live = b.tx.subscribe();
    let awake = b.is_awake().await;
    let file = b.events_file();
    tokio::spawn(async move {
        let mut next = from;
        if let Ok(text) = tokio::fs::read_to_string(file).await {
            for l in text.lines() {
                let Ok(ev) = serde_json::from_str::<Value>(l) else { continue };
                let n = ev["n"].as_u64().unwrap_or(0);
                if n >= next {
                    if out.send(json!({ "event": ev })).await.is_err() {
                        return;
                    }
                    next = n + 1;
                }
            }
        }
        if out.send(json!({ "ready": true, "awake": awake })).await.is_err() {
            return;
        }
        loop {
            tokio::select! {
                ev = live.recv() => {
                    // Too far behind (Lagged) or closed: end; the browser reconnects from its last number.
                    let Ok(ev) = ev else { return };
                    let n = ev["n"].as_u64().unwrap_or(0);
                    if n >= next {
                        next = n + 1;
                        if out.send(json!({ "event": ev })).await.is_err() {
                            return;
                        }
                    }
                }
                // The browser left: don't wait for the next event to notice.
                _ = out.closed() => return,
            }
        }
    });
    rx
}
