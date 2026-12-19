//! Boxes: one sealed container per chat, running Claude Code.
//!
//! A box is *awake* while its container runs and *asleep* otherwise; its
//! folder (`<data>/boxes/<chat>/`) keeps the repository (`work/`), Claude's
//! home with the conversation (`home/`), `meta.json` and the event log
//! (`events.jsonl`), so a sleeping chat wakes up where it left off
//! (`claude --resume`).

use super::{Guard, github, write_private};
use crate::proto::Limits;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{Mutex, broadcast};

/// Longest text kept from one tool result or message; the rest is cut.
const MAX_TEXT: usize = 20_000;

const SYSTEM_PROMPT: &str = "You are working inside Workshop, a sealed box on the user's own server. \
/work holds the project (or nothing, if this chat has no repository). The internet works, but the \
user's other websites and home network are unreachable on purpose, and you have no GitHub token here. \
When you finish a piece of work, commit it to the current git branch with a clear message. Never try \
to push: the user publishes your branch as a pull request with the Publish button. The box has \
limited memory and processor time, so prefer focused builds and tests over full rebuilds.";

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
    /// The folders were handed to the box's user (`podman unshare chown`).
    #[serde(default)]
    pub prepared: bool,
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
pub async fn get(g: &Guard, id: &str) -> Arc<BoxState> {
    let mut map = g.boxes.lock().await;
    if let Some(b) = map.get(id) {
        return b.clone();
    }
    let dir = g.boxes_dir().join(id);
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

pub async fn send(g: &Arc<Guard>, id: &str, text: String, repo: Option<String>, limits: Limits) -> Result<(), String> {
    let b = get(g, id).await;
    for sub in ["work", "home"] {
        std::fs::create_dir_all(b.dir.join(sub)).map_err(|e| format!("Couldn't create the box's folder: {e}"))?;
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
            let (g, b) = (g.clone(), b.clone());
            tokio::spawn(async move { wake(g, b, repo).await });
        }
    }
    Ok(())
}

async fn take_slot(g: &Guard, b: &BoxState, max: u32) {
    let mut told = false;
    loop {
        let notified = g.slot_freed.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        {
            let mut running = g.running.lock().await;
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

async fn free_slot(g: &Guard) {
    let mut running = g.running.lock().await;
    *running = running.saturating_sub(1);
    drop(running);
    g.slot_freed.notify_waiters();
}

async fn fail_start(g: &Guard, b: &BoxState, msg: String, held_slot: bool) {
    {
        let mut inner = b.inner.lock().await;
        inner.phase = Phase::Asleep;
        inner.pending.clear();
        inner.busy = false;
    }
    if held_slot {
        free_slot(g).await;
    }
    b.status("error", &msg).await;
}

async fn stopped_while_starting(b: &BoxState) -> bool {
    b.inner.lock().await.stop_reason.is_some()
}

/// Wake a sleeping box: wait for a slot, clone the repo the first time,
/// start the container and hand Claude the waiting messages.
async fn wake(g: Arc<Guard>, b: Arc<BoxState>, repo: Option<String>) {
    let limits = b.inner.lock().await.limits;
    take_slot(&g, &b, limits.max_parallel).await;
    if stopped_while_starting(&b).await {
        return fail_start(&g, &b, "Stopped before it started.".into(), true).await;
    }

    let mut meta = b.load_meta();
    if meta.repo.is_none()
        && let Some(r) = repo
    {
        b.status("cloning", &format!("Copying {r} from GitHub…")).await;
        let Some(token) = g.github_token().await else {
            return fail_start(&g, &b, "Connect GitHub first, in Settings.".into(), true).await;
        };
        match github::clone(&g, &token, &r, &b.dir.join("work"), &b.id).await {
            Ok((branch, default_branch)) => {
                meta.repo = Some(r);
                meta.branch = Some(branch);
                meta.default_branch = Some(default_branch);
                b.save_meta(&meta);
            }
            Err(e) => return fail_start(&g, &b, e, true).await,
        }
    }
    if !meta.prepared {
        b.status("starting", "Preparing the box…").await;
        let work = b.dir.join("work");
        let home = b.dir.join("home");
        let out = Command::new("podman")
            .arg("unshare")
            .arg("chown")
            .arg("-R")
            .arg("1000:1000")
            .arg(&work)
            .arg(&home)
            .output()
            .await;
        match out {
            Ok(o) if o.status.success() => {
                meta.prepared = true;
                b.save_meta(&meta);
            }
            Ok(o) => {
                let msg = format!("Couldn't prepare the box's files: {}", String::from_utf8_lossy(&o.stderr).trim());
                return fail_start(&g, &b, msg, true).await;
            }
            Err(e) => return fail_start(&g, &b, podman_missing(e), true).await,
        }
    }
    if stopped_while_starting(&b).await {
        return fail_start(&g, &b, "Stopped before it started.".into(), true).await;
    }

    b.status("starting", "Starting the box…").await;
    let Some(token) = g.claude_token().await else {
        return fail_start(&g, &b, "Connect your Claude account first, in Settings.".into(), true).await;
    };
    let mut cmd = podman_run(&g, &b, &meta, &limits, &token);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return fail_start(&g, &b, podman_missing(e), true).await,
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let mut stdin = child.stdin.take();

    let pending = {
        let mut inner = b.inner.lock().await;
        inner.phase = Phase::Awake;
        inner.busy = true;
        inner.last_active = Instant::now();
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
        let id = b.id.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(l)) = lines.next_line().await {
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
    let (reason, had_pending) = {
        let mut inner = b.inner.lock().await;
        inner.phase = Phase::Asleep;
        inner.stdin = None;
        inner.busy = false;
        (inner.stop_reason.take(), !inner.pending.is_empty())
    };
    free_slot(&g).await;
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
            Box::pin(wake(g, b, None)).await;
        }
    }
}

fn podman_missing(e: std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        "Podman isn't installed. Run the guard installer again.".into()
    } else {
        format!("Couldn't start podman: {e}")
    }
}

fn podman_run(g: &Guard, b: &BoxState, meta: &Meta, l: &Limits, token: &str) -> Command {
    let mut c = Command::new("podman");
    let work = b.dir.join("work");
    let home = b.dir.join("home");
    c.arg("run")
        .arg("-i")
        .arg("--rm")
        .arg(format!("--name=wsbox-{}", b.id))
        .arg("--hostname=workshop")
        .arg("--user=1000:1000")
        .arg("--cap-drop=all")
        .arg("--security-opt=no-new-privileges")
        .arg("--read-only")
        .arg("--tmpfs=/tmp:rw,exec,nosuid,size=2g")
        .arg("--pids-limit=1024")
        .arg(format!("--memory={}m", l.mem_mb))
        .arg(format!("--memory-swap={}m", l.mem_mb))
        .arg(format!("--cpus={:.2}", l.cpus))
        // Lowest CPU priority: the websites always come first.
        .arg("--cpu-shares=2")
        .arg(format!("--volume={}:/work", work.display()))
        .arg(format!("--volume={}:/home/box", home.display()))
        .arg("--workdir=/work")
        .arg("--env=HOME=/home/box")
        .arg("--env=DISABLE_AUTOUPDATER=1")
        .arg("--env=GIT_AUTHOR_NAME=Claude")
        .arg("--env=GIT_AUTHOR_EMAIL=noreply@anthropic.com")
        .arg("--env=GIT_COMMITTER_NAME=Claude")
        .arg("--env=GIT_COMMITTER_EMAIL=noreply@anthropic.com");
    if let Some(p) = &g.cgroup_parent {
        c.arg(format!("--cgroup-parent={p}"));
    }
    // The token goes through the environment, never the command line (`ps`).
    let var = if token.starts_with("sk-ant-oat") { "CLAUDE_CODE_OAUTH_TOKEN" } else { "ANTHROPIC_API_KEY" };
    c.arg(format!("--env={var}")).env(var, token);
    for a in &g.cfg.podman_args {
        c.arg(a);
    }
    c.arg(&g.cfg.image)
        .arg("claude")
        .arg("-p")
        .arg("--input-format=stream-json")
        .arg("--output-format=stream-json")
        .arg("--verbose")
        .arg("--dangerously-skip-permissions")
        .arg("--append-system-prompt")
        .arg(SYSTEM_PROMPT);
    if let Some(s) = &meta.session {
        c.arg("--resume").arg(s);
    }
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    c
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

/// Stop Claude and put the box to sleep; the chat can continue later.
pub async fn stop(g: &Guard, id: &str, reason: &str) {
    let b = get(g, id).await;
    let phase = {
        let mut inner = b.inner.lock().await;
        inner.pending.clear();
        if inner.phase != Phase::Asleep {
            inner.stop_reason = Some(reason.to_string());
        }
        inner.stdin = None;
        inner.phase
    };
    if phase == Phase::Asleep {
        return;
    }
    let _ = Command::new("podman")
        .args(["kill", &format!("wsbox-{id}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

pub async fn delete(g: &Guard, id: &str) -> Result<(), String> {
    stop(g, id, "Deleted.").await;
    let b = get(g, id).await;
    for _ in 0..60 {
        if !b.is_awake().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    if b.is_awake().await {
        return Err("The box didn't stop in time. Try again in a moment.".into());
    }
    if b.dir.exists() {
        // Files inside belong to the box's user; remove them from its namespace.
        let ok = Command::new("podman")
            .arg("unshare")
            .arg("rm")
            .arg("-rf")
            .arg(&b.dir)
            .status()
            .await
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok && b.dir.exists() {
            std::fs::remove_dir_all(&b.dir).map_err(|e| format!("Couldn't delete the box's files: {e}"))?;
        }
    }
    let _ = std::fs::remove_dir_all(g.cfg.data_dir.join("publish").join(id));
    g.boxes.lock().await.remove(id);
    Ok(())
}

async fn disk_mb(dir: &Path) -> Option<u64> {
    let out = Command::new("podman").arg("unshare").arg("du").arg("-sm").arg(dir).output().await.ok()?;
    String::from_utf8_lossy(&out.stdout).split_whitespace().next()?.parse().ok()
}

/// Every 30 s: put idle boxes to sleep and stop boxes over their disk limit.
pub async fn housekeeping(g: Arc<Guard>) {
    let mut tick = tokio::time::interval(Duration::from_secs(30));
    let mut round: u64 = 0;
    loop {
        tick.tick().await;
        round += 1;
        let boxes: Vec<Arc<BoxState>> = g.boxes.lock().await.values().cloned().collect();
        for b in boxes {
            let (awake, idle_for, limits, busy) = {
                let i = b.inner.lock().await;
                (i.phase == Phase::Awake, i.last_active.elapsed(), i.limits, i.busy)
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
            if round.is_multiple_of(2)
                && let Some(used) = disk_mb(&b.dir).await
                && used > limits.disk_mb as u64
            {
                let msg = format!(
                    "Stopped: this box used {:.1} GB of disk, more than its limit of {:.1} GB. \
                             Raise the limit in Settings or ask Claude to clean up build files.",
                    used as f64 / 1024.0,
                    limits.disk_mb as f64 / 1024.0
                );
                stop(&g, &b.id, &msg).await;
            }
        }
    }
}

/// Send the chat's events numbered `from` and up, then new ones as they happen.
pub async fn stream_events(g: &Guard, id: &str, from: u64, w: &mut tokio::net::unix::OwnedWriteHalf) {
    async fn put(w: &mut tokio::net::unix::OwnedWriteHalf, v: &Value) -> bool {
        let mut s = v.to_string();
        s.push('\n');
        w.write_all(s.as_bytes()).await.is_ok()
    }
    if !crate::proto::valid_chat_id(id) {
        let _ = put(w, &json!({ "error": "That chat doesn't exist." })).await;
        return;
    }
    let b = get(g, id).await;
    // Subscribe before reading the file so nothing falls in between.
    let mut rx = b.tx.subscribe();
    let mut next = from;
    if let Ok(text) = tokio::fs::read_to_string(b.events_file()).await {
        for l in text.lines() {
            let Ok(ev) = serde_json::from_str::<Value>(l) else { continue };
            let n = ev["n"].as_u64().unwrap_or(0);
            if n >= next {
                if !put(w, &json!({ "event": ev })).await {
                    return;
                }
                next = n + 1;
            }
        }
    }
    let awake = b.is_awake().await;
    if !put(w, &json!({ "ready": true, "awake": awake })).await {
        return;
    }
    let mut ping = tokio::time::interval(Duration::from_secs(15));
    ping.tick().await;
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(ev) => {
                    let n = ev["n"].as_u64().unwrap_or(0);
                    if n >= next {
                        next = n + 1;
                        if !put(w, &json!({ "event": ev })).await { return; }
                    }
                }
                // Too far behind: the app reconnects from the last number it has.
                Err(_) => return,
            },
            _ = ping.tick() => {
                if !put(w, &json!({ "ping": true })).await { return; }
            }
        }
    }
}
