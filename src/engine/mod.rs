//! The engine: everything behind the chat on a Linux server. It runs inside
//! the app (no separate service, no root): accounts, boxes, the queue,
//! limits, GitHub and the boxes' filtering proxy.

mod boxes;
mod github;
pub mod proxy;
mod tools;

use crate::proto::{self, Limits, Request, SecretKind};
use crate::sandbox;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{Mutex, Notify, mpsc};

pub use boxes::BoxState;

#[derive(Serialize, Deserialize, Default, Clone)]
struct Secrets {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claude: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    github: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    github_login: Option<String>,
}

/// What the start-up check found out about making boxes on this server.
#[derive(Clone, Default, Serialize)]
pub struct SandboxStatus {
    pub checked: bool,
    pub ok: bool,
    /// The box shares the server's /proc (see docs/SECURITY.md).
    pub shared_proc: bool,
    pub message: String,
}

pub struct Engine {
    pub data: PathBuf,
    secrets: Mutex<Secrets>,
    pub boxes: Mutex<HashMap<String, Arc<BoxState>>>,
    /// Boxes currently awake (holding a slot).
    pub running: Mutex<usize>,
    pub slot_freed: Notify,
    pub tools: Arc<tools::Tools>,
    pub ceiling: Limits,
    sandbox: Mutex<SandboxStatus>,
    shared_proc: AtomicBool,
}

/// Write a file only the app's user can read, atomically.
pub fn write_private(path: &Path, body: &[u8]) -> std::io::Result<()> {
    crate::store::write_atomic(path, body)
}

fn total_memory_mb() -> u32 {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("MemTotal:"))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
        })
        .map(|kb| (kb / 1024) as u32)
        .unwrap_or(4096)
}

impl Engine {
    pub fn new(data: &Path) -> Result<Arc<Engine>, String> {
        std::fs::create_dir_all(data.join("boxes")).map_err(|e| format!("Couldn't create {}: {e}", data.display()))?;
        // Boxes mount folders by absolute path.
        let data = &std::fs::canonicalize(data).map_err(|e| format!("Couldn't find {}: {e}", data.display()))?;
        let secrets: Secrets = std::fs::read(data.join("secrets.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f32;
        let e = Arc::new(Engine {
            data: data.to_path_buf(),
            secrets: Mutex::new(secrets),
            boxes: Mutex::new(HashMap::new()),
            running: Mutex::new(0),
            slot_freed: Notify::new(),
            tools: Arc::new(tools::Tools::new(data)),
            ceiling: Limits {
                mem_mb: total_memory_mb(),
                cpus: threads,
                disk_mb: 100 * 1024,
                max_parallel: 4,
                idle_minutes: 240,
            },
            sandbox: Mutex::new(SandboxStatus::default()),
            shared_proc: AtomicBool::new(false),
        });
        tokio::spawn(boxes::housekeeping(e.clone()));
        let me = e.clone();
        tokio::spawn(async move {
            me.check_sandbox().await;
        });
        Ok(e)
    }

    pub fn boxes_dir(&self) -> PathBuf {
        self.data.join("boxes")
    }

    pub async fn claude_token(&self) -> Option<String> {
        self.secrets.lock().await.claude.clone()
    }

    pub async fn github_token(&self) -> Option<String> {
        self.secrets.lock().await.github.clone()
    }

    pub fn note_shared_proc(&self) {
        self.shared_proc.store(true, Ordering::SeqCst);
    }

    /// The app's limits, never above what this machine has.
    pub fn clamp(&self, l: Limits) -> Limits {
        let c = self.ceiling;
        Limits {
            mem_mb: l.mem_mb.clamp(256, c.mem_mb),
            cpus: if l.cpus.is_finite() { l.cpus.clamp(1.0, c.cpus) } else { 1.0 },
            disk_mb: l.disk_mb.clamp(512, c.disk_mb),
            max_parallel: l.max_parallel.clamp(1, c.max_parallel),
            idle_minutes: l.idle_minutes.clamp(1, c.idle_minutes),
        }
    }

    async fn save_secrets(&self, s: &Secrets) -> Result<(), String> {
        let body = serde_json::to_vec_pretty(s).map_err(|e| e.to_string())?;
        write_private(&self.data.join("secrets.json"), &body)
            .map_err(|e| format!("Couldn't save the account details: {e}"))
    }

    /// Start an empty box once to find out whether this server allows it.
    pub async fn check_sandbox(&self) -> SandboxStatus {
        {
            let s = self.sandbox.lock().await;
            if s.checked && s.ok {
                return s.clone();
            }
        }
        let dir = self.data.join("selftest");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(dir.join("work"));
        let _ = std::fs::create_dir_all(dir.join("home"));
        let sock = dir.join("proxy.sock");
        // An ordinary program of the same user outside the box: the box must
        // not be able to look into it (its environment, files or memory).
        let mut neighbour = tokio::process::Command::new("sleep");
        neighbour.arg("60").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
        let neighbour = neighbour.spawn().ok();
        let probe = match neighbour.as_ref().and_then(|n| n.id()) {
            Some(pid) => format!(
                " && ! cat /proc/{pid}/environ >/dev/null 2>&1 && ! ls /proc/{pid}/root/ >/dev/null 2>&1 \
                 && ! ls /proc/{pid}/cwd/ >/dev/null 2>&1"
            ),
            None => String::new(),
        };
        // DATA_DIR goes in through the environment, not into the script text.
        let script =
            format!("test -d /work && test -w /work && ! test -e /etc/autonode && ! test -e \"$WS_DATA\"{probe}");
        let result = match proxy::serve(&sock) {
            Err(e) => Err(format!("Couldn't open a test connection: {e}")),
            Ok(task) => {
                let spec = sandbox::BoxSpec {
                    work: dir.join("work"),
                    home: dir.join("home"),
                    read_only: vec![],
                    proxy_socket: sock.clone(),
                    cpus: vec![],
                    tmp_mb: 64,
                    share_proc: false,
                    env: vec![
                        ("PATH".into(), "/usr/bin:/bin".into()),
                        ("WS_DATA".into(), self.data.display().to_string()),
                    ],
                    argv: vec!["/bin/sh".into(), "-c".into(), script],
                };
                let r = match boxes::helper(&spec) {
                    Err(e) => Err(e),
                    Ok(mut cmd) => {
                        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
                        match tokio::time::timeout(std::time::Duration::from_secs(20), cmd.output()).await {
                            Err(_) => Err("The test box didn't finish in time.".to_string()),
                            Ok(Err(e)) => Err(format!("Couldn't start a test box: {e}")),
                            Ok(Ok(out)) => {
                                let err = String::from_utf8_lossy(&out.stderr).to_string();
                                if err.contains(sandbox::SHARED_PROC_MARK) {
                                    self.note_shared_proc();
                                }
                                if out.status.success() {
                                    Ok(())
                                } else {
                                    let detail = err
                                        .lines()
                                        .filter(|l| !l.contains(sandbox::SHARED_PROC_MARK))
                                        .collect::<Vec<_>>()
                                        .join(" ");
                                    let why = if detail.is_empty() {
                                        "a test box could see something it shouldn't".to_string()
                                    } else {
                                        detail
                                    };
                                    Err(format!(
                                        "This server doesn't let Workshop make sealed boxes ({why}). \
                                         See \"Boxes can't start\" in the README."
                                    ))
                                }
                            }
                        }
                    }
                };
                task.abort();
                r
            }
        };
        drop(neighbour);
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = self.sandbox.lock().await;
        *s = SandboxStatus {
            checked: true,
            ok: result.is_ok(),
            shared_proc: self.shared_proc.load(Ordering::SeqCst),
            message: result.err().unwrap_or_default(),
        };
        if !s.ok {
            eprintln!("{}", s.message);
        }
        s.clone()
    }

    /// Why boxes can't start on this server, if they can't.
    pub async fn sandbox_problem(&self) -> Option<String> {
        let s = self.check_sandbox().await;
        (!s.ok).then_some(s.message)
    }

    pub async fn events(self: &Arc<Self>, chat: &str, from: u64) -> mpsc::Receiver<Value> {
        boxes::events(self, chat, from).await
    }

    pub async fn call(self: &Arc<Self>, req: Request) -> Result<Value, String> {
        match req {
            Request::Status => {
                let s = self.secrets.lock().await.clone();
                let mut awake = Vec::new();
                for (id, b) in self.boxes.lock().await.iter() {
                    if b.is_awake().await {
                        awake.push(id.clone());
                    }
                }
                let mut sandbox = self.sandbox.lock().await.clone();
                sandbox.shared_proc = self.shared_proc.load(Ordering::SeqCst);
                Ok(json!({
                    "version": proto::VERSION,
                    "claude": s.claude.is_some(),
                    "github": s.github_login,
                    "ceiling": self.ceiling,
                    "awake": awake,
                    "sandbox": sandbox,
                    "claude_code": self.tools.version(),
                }))
            }
            Request::SetSecret { kind, value } => self.set_secret(kind, value.trim().to_string()).await,
            Request::ClearSecret { kind } => {
                let mut s = self.secrets.lock().await;
                let mut next = s.clone();
                match kind {
                    SecretKind::Claude => next.claude = None,
                    SecretKind::Github => {
                        next.github = None;
                        next.github_login = None;
                    }
                }
                self.save_secrets(&next).await?;
                *s = next;
                Ok(json!({}))
            }
            Request::Repos => {
                let t = self.github_token().await.ok_or("Connect GitHub first, in Settings.")?;
                github::repos(self, &t).await
            }
            Request::Send { chat, text, repo, limits } => {
                if !proto::valid_chat_id(&chat) {
                    return Err("That chat doesn't exist.".into());
                }
                if text.trim().is_empty() || text.len() > 100_000 {
                    return Err("Messages can be up to 100,000 characters.".into());
                }
                if let Some(r) = &repo
                    && !proto::valid_repo(r)
                {
                    return Err("That isn't a GitHub repository name.".into());
                }
                if self.claude_token().await.is_none() {
                    return Err("Connect your Claude account first, in Settings.".into());
                }
                boxes::send(self, &chat, text, repo, self.clamp(limits)).await?;
                Ok(json!({}))
            }
            Request::Stop { chat } => {
                if !proto::valid_chat_id(&chat) {
                    return Err("That chat doesn't exist.".into());
                }
                boxes::stop(self, &chat, "Stopped. Send a message to continue.").await;
                Ok(json!({}))
            }
            Request::Delete { chat } => {
                if !proto::valid_chat_id(&chat) {
                    return Err("That chat doesn't exist.".into());
                }
                boxes::delete(self, &chat).await?;
                Ok(json!({}))
            }
            Request::Publish { chat, title, body } => {
                if !proto::valid_chat_id(&chat) {
                    return Err("That chat doesn't exist.".into());
                }
                let t = self.github_token().await.ok_or("Connect GitHub first, in Settings.")?;
                let url = github::publish(self, &chat, &t, title.trim(), body.trim()).await?;
                Ok(json!({ "url": url }))
            }
        }
    }

    async fn set_secret(&self, kind: SecretKind, value: String) -> Result<Value, String> {
        // Tokens go into curl's config on stdin, so no quotes, backslashes or spaces.
        let odd = |c: char| c.is_whitespace() || c.is_control() || c == '"' || c == '\\' || !c.is_ascii();
        if value.is_empty() || value.len() > 4096 || value.chars().any(odd) {
            return Err("That doesn't look like a token. Copy it again without spaces.".into());
        }
        let mut next = self.secrets.lock().await.clone();
        match kind {
            SecretKind::Claude => {
                if !value.starts_with("sk-ant-") {
                    return Err("Claude tokens start with \"sk-ant-\". Run `claude setup-token` on any computer \
                                and paste what it prints."
                        .into());
                }
                next.claude = Some(value);
            }
            SecretKind::Github => {
                let login = github::whoami(self, &value).await?;
                next.github = Some(value);
                next.github_login = Some(login);
            }
        }
        let mut s = self.secrets.lock().await;
        self.save_secrets(&next).await?;
        *s = next.clone();
        Ok(json!({ "github": next.github_login }))
    }
}
