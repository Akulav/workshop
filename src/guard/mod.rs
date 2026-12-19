//! The guard service: socket server, settings, idle exit.

mod boxes;
mod cgroup;
mod github;

use crate::proto::{self, Envelope, Limits, MAX_LINE, Reply, Request, SecretKind};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, Notify};

pub use boxes::BoxState;

const DEFAULT_CONFIG: &str = "/etc/workshop-guard/config.json";

/// Root-owned settings written by the installer. The app can't change them.
#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct Config {
    /// File holding the shared token (mode 0640, root:workshop).
    pub token_file: PathBuf,
    /// Boxes, secrets and git scratch space (mode 0700, owned by `workshop`).
    pub data_dir: PathBuf,
    /// Used only when systemd did not hand us a socket.
    pub socket: PathBuf,
    pub image: String,
    /// The most the app may ask for. Totals are enforced by systemd too.
    pub ceiling: Limits,
    /// Extra `podman run` arguments: network and DNS by default.
    pub podman_args: Vec<String>,
    /// Exit when nothing has happened for this long (systemd restarts us on demand).
    pub exit_after_idle_secs: u64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            token_file: "/etc/workshop-guard/token".into(),
            data_dir: "/var/lib/workshop-guard".into(),
            socket: "/run/workshop-guard/guard.sock".into(),
            image: "localhost/workshop-box:latest".into(),
            ceiling: Limits { mem_mb: 4096, cpus: 3.0, disk_mb: 20480, max_parallel: 2, idle_minutes: 60 },
            podman_args: vec!["--network=pasta:--no-map-gw".into(), "--dns=1.1.1.1".into(), "--dns=9.9.9.9".into()],
            exit_after_idle_secs: 600,
        }
    }
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct Secrets {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claude: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    github: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    github_login: Option<String>,
}

pub struct Guard {
    pub cfg: Config,
    token: String,
    secrets: Mutex<Secrets>,
    pub boxes: Mutex<HashMap<String, Arc<BoxState>>>,
    /// Boxes currently awake (holding a slot).
    pub running: Mutex<usize>,
    pub slot_freed: Notify,
    last_activity: std::sync::Mutex<Instant>,
    open_streams: AtomicUsize,
    /// The cgroup boxes are put in, so their limits apply (None: podman's default).
    pub cgroup_parent: Option<String>,
}

impl Guard {
    pub fn touch(&self) {
        *self.last_activity.lock().unwrap() = Instant::now();
    }

    pub fn boxes_dir(&self) -> PathBuf {
        self.cfg.data_dir.join("boxes")
    }

    pub async fn claude_token(&self) -> Option<String> {
        self.secrets.lock().await.claude.clone()
    }

    pub async fn github_token(&self) -> Option<String> {
        self.secrets.lock().await.github.clone()
    }

    /// The app's limits, never above the installer's ceiling.
    pub fn clamp(&self, l: Limits) -> Limits {
        let c = self.cfg.ceiling;
        Limits {
            mem_mb: l.mem_mb.clamp(256, c.mem_mb),
            cpus: if l.cpus.is_finite() { l.cpus.clamp(0.25, c.cpus) } else { 1.0 },
            disk_mb: l.disk_mb.clamp(512, c.disk_mb),
            max_parallel: l.max_parallel.clamp(1, c.max_parallel),
            idle_minutes: l.idle_minutes.clamp(1, c.idle_minutes),
        }
    }

    async fn save_secrets(&self, s: &Secrets) -> Result<(), String> {
        let path = self.cfg.data_dir.join("secrets.json");
        let body = serde_json::to_vec_pretty(s).map_err(|e| e.to_string())?;
        write_private(&path, &body).map_err(|e| format!("Couldn't save the account details: {e}"))
    }
}

/// Write a file only the guard's user can read, atomically.
pub fn write_private(path: &Path, body: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension(format!("tmp{}", rand::random::<u32>()));
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(body)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

pub async fn run() -> Result<(), String> {
    let cfg_path = std::env::var("WORKSHOP_GUARD_CONFIG").unwrap_or_else(|_| DEFAULT_CONFIG.into());
    let cfg: Config = match std::fs::read(&cfg_path) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("{cfg_path} is not valid JSON: {e}"))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
        Err(e) => return Err(format!("Couldn't read {cfg_path}: {e}")),
    };
    let token = std::fs::read_to_string(&cfg.token_file)
        .map_err(|e| {
            format!("Couldn't read the token file {}: {e}. Run the installer again.", cfg.token_file.display())
        })?
        .trim()
        .to_string();
    if token.len() < 32 {
        return Err("The token file is too short. Run the installer again.".into());
    }

    std::fs::create_dir_all(cfg.data_dir.join("boxes")).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&cfg.data_dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    let secrets: Secrets = std::fs::read(cfg.data_dir.join("secrets.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();

    let cgroup_parent = cgroup::prepare();
    match &cgroup_parent {
        Some(p) => eprintln!("Boxes go in cgroup {p}"),
        None => eprintln!("Couldn't prepare a cgroup for boxes; podman decides where they go"),
    }

    let listener = take_listener(&cfg.socket)?;
    let guard = Arc::new(Guard {
        token,
        secrets: Mutex::new(secrets),
        boxes: Mutex::new(HashMap::new()),
        running: Mutex::new(0),
        slot_freed: Notify::new(),
        last_activity: std::sync::Mutex::new(Instant::now()),
        open_streams: AtomicUsize::new(0),
        cgroup_parent,
        cfg,
    });
    eprintln!("workshop-guard {} ready", proto::VERSION);

    tokio::spawn(boxes::housekeeping(guard.clone()));

    let mut tick = tokio::time::interval(Duration::from_secs(15));
    loop {
        tokio::select! {
            conn = listener.accept() => {
                let Ok((stream, _)) = conn else { continue };
                guard.touch();
                let g = guard.clone();
                tokio::spawn(async move { handle(g, stream).await });
            }
            _ = tick.tick() => {
                if idle_long_enough(&guard).await {
                    eprintln!("Nothing to do for a while; exiting until the next request");
                    return Ok(());
                }
            }
        }
    }
}

async fn idle_long_enough(g: &Guard) -> bool {
    if g.open_streams.load(Ordering::SeqCst) > 0 || *g.running.lock().await > 0 {
        return false;
    }
    for b in g.boxes.lock().await.values() {
        if b.is_awake().await {
            return false;
        }
    }
    let quiet = g.last_activity.lock().unwrap().elapsed();
    quiet > Duration::from_secs(g.cfg.exit_after_idle_secs)
}

/// systemd socket activation (fd 3), or bind the socket ourselves.
fn take_listener(path: &Path) -> Result<UnixListener, String> {
    let fds = std::env::var("LISTEN_FDS").ok().and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
    let pid_ok = std::env::var("LISTEN_PID").ok().and_then(|v| v.parse::<u32>().ok()) == Some(std::process::id());
    if fds >= 1 && pid_ok {
        use std::os::fd::FromRawFd;
        // SAFETY: systemd passes the listening socket as fd 3 (SD_LISTEN_FDS_START)
        // and nothing else in this process owns that descriptor.
        let std_listener = unsafe { std::os::unix::net::UnixListener::from_raw_fd(3) };
        std_listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        return UnixListener::from_std(std_listener).map_err(|e| e.to_string());
    }
    let _ = std::fs::remove_file(path);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let l = UnixListener::bind(path).map_err(|e| format!("Couldn't listen on {}: {e}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660)).map_err(|e| e.to_string())?;
    Ok(l)
}

async fn handle(g: Arc<Guard>, stream: UnixStream) {
    let (r, mut w) = stream.into_split();
    let mut reader = BufReader::new(r.take(MAX_LINE as u64 + 1));
    let mut line = String::new();
    let read = tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut line)).await;
    if !matches!(read, Ok(Ok(n)) if n > 0 && n <= MAX_LINE) {
        return;
    }
    let env: Envelope = match serde_json::from_str(&line) {
        Ok(e) => e,
        Err(_) => return send(&mut w, &Reply::err("The guard didn't understand that request.")).await,
    };
    if !bool::from(env.token.as_bytes().ct_eq(g.token.as_bytes())) {
        return send(&mut w, &Reply::err("Wrong guard token. Run the guard installer again.")).await;
    }

    if let Request::Events { chat, from } = env.req {
        g.open_streams.fetch_add(1, Ordering::SeqCst);
        boxes::stream_events(&g, &chat, from, &mut w).await;
        g.open_streams.fetch_sub(1, Ordering::SeqCst);
        g.touch();
        return;
    }

    let reply = dispatch(&g, env.req).await;
    g.touch();
    send(&mut w, &reply).await;
}

async fn send(w: &mut tokio::net::unix::OwnedWriteHalf, reply: &Reply) {
    let mut s = serde_json::to_string(reply).unwrap_or_else(|_| "{\"ok\":false}".into());
    s.push('\n');
    let _ = w.write_all(s.as_bytes()).await;
}

async fn dispatch(g: &Arc<Guard>, req: Request) -> Reply {
    match req {
        Request::Status => {
            let s = g.secrets.lock().await.clone();
            let mut awake = Vec::new();
            for (id, b) in g.boxes.lock().await.iter() {
                if b.is_awake().await {
                    awake.push(id.clone());
                }
            }
            Reply::ok(json!({
                "version": proto::VERSION,
                "claude": s.claude.is_some(),
                "github": s.github_login,
                "ceiling": g.cfg.ceiling,
                "awake": awake,
                "limits_enforced": g.cgroup_parent.is_some(),
            }))
        }
        Request::SetSecret { kind, value } => set_secret(g, kind, value.trim().to_string()).await,
        Request::ClearSecret { kind } => {
            let mut s = g.secrets.lock().await;
            let mut next = s.clone();
            match kind {
                SecretKind::Claude => next.claude = None,
                SecretKind::Github => {
                    next.github = None;
                    next.github_login = None;
                }
            }
            match g.save_secrets(&next).await {
                Ok(()) => {
                    *s = next;
                    Reply::ok(json!({}))
                }
                Err(e) => Reply::err(e),
            }
        }
        Request::Repos => match g.github_token().await {
            None => Reply::err("Connect GitHub first, in Settings."),
            Some(t) => match github::repos(g, &t).await {
                Ok(v) => Reply::ok(v),
                Err(e) => Reply::err(e),
            },
        },
        Request::Send { chat, text, repo, limits } => {
            if !proto::valid_chat_id(&chat) {
                return Reply::err("That chat doesn't exist.");
            }
            if text.trim().is_empty() || text.len() > 100_000 {
                return Reply::err("Messages can be up to 100,000 characters.");
            }
            if let Some(r) = &repo
                && !proto::valid_repo(r)
            {
                return Reply::err("That isn't a GitHub repository name.");
            }
            if g.claude_token().await.is_none() {
                return Reply::err("Connect your Claude account first, in Settings.");
            }
            match boxes::send(g, &chat, text, repo, g.clamp(limits)).await {
                Ok(()) => Reply::ok(json!({})),
                Err(e) => Reply::err(e),
            }
        }
        Request::Stop { chat } => {
            if !proto::valid_chat_id(&chat) {
                return Reply::err("That chat doesn't exist.");
            }
            boxes::stop(g, &chat, "Stopped. Send a message to continue.").await;
            Reply::ok(json!({}))
        }
        Request::Delete { chat } => {
            if !proto::valid_chat_id(&chat) {
                return Reply::err("That chat doesn't exist.");
            }
            match boxes::delete(g, &chat).await {
                Ok(()) => Reply::ok(json!({})),
                Err(e) => Reply::err(e),
            }
        }
        Request::Publish { chat, title, body } => {
            if !proto::valid_chat_id(&chat) {
                return Reply::err("That chat doesn't exist.");
            }
            let Some(t) = g.github_token().await else {
                return Reply::err("Connect GitHub first, in Settings.");
            };
            match github::publish(g, &chat, &t, title.trim(), body.trim()).await {
                Ok(url) => Reply::ok(json!({ "url": url })),
                Err(e) => Reply::err(e),
            }
        }
        Request::Events { .. } => Reply::err("unreachable"),
    }
}

async fn set_secret(g: &Arc<Guard>, kind: SecretKind, value: String) -> Reply {
    // Tokens go into curl's config on stdin, so no quotes, backslashes or spaces.
    let odd = |c: char| c.is_whitespace() || c.is_control() || c == '"' || c == '\\' || !c.is_ascii();
    if value.is_empty() || value.len() > 4096 || value.chars().any(odd) {
        return Reply::err("That doesn't look like a token. Copy it again without spaces.");
    }
    let mut next = g.secrets.lock().await.clone();
    match kind {
        SecretKind::Claude => {
            if !value.starts_with("sk-ant-") {
                return Reply::err(
                    "Claude tokens start with \"sk-ant-\". Run `claude setup-token` on any computer and paste what it prints.",
                );
            }
            next.claude = Some(value);
        }
        SecretKind::Github => match github::whoami(g, &value).await {
            Ok(login) => {
                next.github = Some(value);
                next.github_login = Some(login);
            }
            Err(e) => return Reply::err(e),
        },
    }
    let mut s = g.secrets.lock().await;
    match g.save_secrets(&next).await {
        Ok(()) => {
            *s = next.clone();
            Reply::ok(json!({ "github": next.github_login }))
        }
        Err(e) => Reply::err(e),
    }
}
