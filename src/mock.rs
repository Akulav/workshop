//! The preview engine: used on any computer that isn't Linux, or with
//! `WORKSHOP_PREVIEW=1`. It answers like the real engine but runs
//! nothing: chats get a scripted reply, so the interface can be built and
//! tried anywhere. Nothing it shows is real.

use crate::proto::{self, Limits, Request, SecretKind};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::{Mutex, broadcast, mpsc};

#[derive(Default)]
pub struct Mock {
    claude: Mutex<bool>,
    github: Mutex<Option<String>>,
    chats: Mutex<HashMap<String, Arc<Chat>>>,
}

struct Chat {
    events: Mutex<Vec<Value>>,
    tx: broadcast::Sender<Value>,
    repo: Mutex<Option<String>>,
    /// Bumped by Stop so a running script ends.
    generation: AtomicU64,
    awake: std::sync::atomic::AtomicBool,
}

impl Chat {
    async fn emit(&self, kind: &str, extra: Value) {
        let mut evs = self.events.lock().await;
        let mut ev = json!({ "n": evs.len(), "t": crate::store::now(), "kind": kind });
        if let (Some(o), Value::Object(more)) = (ev.as_object_mut(), extra) {
            o.extend(more);
        }
        evs.push(ev.clone());
        let _ = self.tx.send(ev);
    }
}

impl Mock {
    async fn chat(&self, id: &str) -> Arc<Chat> {
        self.chats
            .lock()
            .await
            .entry(id.to_string())
            .or_insert_with(|| {
                Arc::new(Chat {
                    events: Mutex::new(Vec::new()),
                    tx: broadcast::channel(256).0,
                    repo: Mutex::new(None),
                    generation: AtomicU64::new(0),
                    awake: Default::default(),
                })
            })
            .clone()
    }

    pub async fn call(&self, req: Request) -> Result<Value, String> {
        match req {
            Request::Status => {
                let mut awake = vec![];
                for (id, c) in self.chats.lock().await.iter() {
                    if c.awake.load(Ordering::SeqCst) {
                        awake.push(id.clone());
                    }
                }
                Ok(json!({
                    "version": proto::VERSION,
                    "claude": *self.claude.lock().await,
                    "github": *self.github.lock().await,
                    "ceiling": Limits { mem_mb: 4096, cpus: 3.0, disk_mb: 20480, max_parallel: 2, idle_minutes: 60 },
                    "awake": awake,
                    "sandbox": { "checked": true, "ok": true, "shared_proc": false, "message": "" },
                    "claude_code": null,
                    "preview": true,
                }))
            }
            Request::SetSecret { kind: SecretKind::Claude, value } => {
                if !value.trim().starts_with("sk-ant-") {
                    return Err(
                        "Claude tokens start with \"sk-ant-\". Run `claude setup-token` and paste what it prints."
                            .into(),
                    );
                }
                *self.claude.lock().await = true;
                Ok(json!({}))
            }
            Request::SetSecret { kind: SecretKind::Github, value } => {
                if value.trim().len() < 10 {
                    return Err("GitHub didn't accept that token. Make a new one and paste it again.".into());
                }
                *self.github.lock().await = Some("preview-user".into());
                Ok(json!({ "github": "preview-user" }))
            }
            Request::ClearSecret { kind } => {
                match kind {
                    SecretKind::Claude => *self.claude.lock().await = false,
                    SecretKind::Github => *self.github.lock().await = None,
                }
                Ok(json!({}))
            }
            Request::Repos => {
                if self.github.lock().await.is_none() {
                    return Err("Connect GitHub first, in Settings.".into());
                }
                Ok(json!([
                    { "full_name": "preview-user/auto-node", "name": "auto-node", "owner": "preview-user", "private": false,
                      "description": "Host Node.js and Rust websites from a small dashboard", "language": "JavaScript",
                      "pushed_at": "2026-12-18T20:00:00Z", "default_branch": "main", "stars": 12 },
                    { "full_name": "preview-user/akulavbox", "name": "akulavbox", "owner": "preview-user", "private": true,
                      "description": "Your own cloud and your own apps", "language": "Rust",
                      "pushed_at": "2026-12-17T12:00:00Z", "default_branch": "main", "stars": 3 },
                    { "full_name": "preview-user/tsukimi", "name": "tsukimi", "owner": "preview-user", "private": false,
                      "description": null, "language": "TypeScript",
                      "pushed_at": "2026-11-02T09:00:00Z", "default_branch": "main", "stars": 0 },
                    { "full_name": "preview-user/fast-file-recovery", "name": "fast-file-recovery", "owner": "preview-user", "private": false,
                      "description": "Find deleted files fast", "language": "C#",
                      "pushed_at": "2026-10-11T09:00:00Z", "default_branch": "master", "stars": 41 }
                ]))
            }
            Request::Send { chat, text, repo, .. } => {
                if !*self.claude.lock().await {
                    return Err("Connect your Claude account first, in Settings.".into());
                }
                let c = self.chat(&chat).await;
                if c.repo.lock().await.is_none() {
                    *c.repo.lock().await = repo.clone();
                }
                c.emit("user", json!({ "text": text })).await;
                let generation = c.generation.fetch_add(1, Ordering::SeqCst) + 1;
                let repo = c.repo.lock().await.clone();
                tokio::spawn(script(c, generation, text, repo));
                Ok(json!({}))
            }
            Request::Stop { chat } => {
                let c = self.chat(&chat).await;
                c.generation.fetch_add(1, Ordering::SeqCst);
                if c.awake.swap(false, Ordering::SeqCst) {
                    c.emit("status", json!({ "state": "asleep", "message": "Stopped. Send a message to continue." }))
                        .await;
                }
                Ok(json!({}))
            }
            Request::Delete { chat } => {
                self.chats.lock().await.remove(&chat);
                Ok(json!({}))
            }
            Request::Publish { chat, .. } => {
                let c = self.chat(&chat).await;
                let Some(repo) = c.repo.lock().await.clone() else {
                    return Err("This chat isn't connected to a repository, so there's nothing to publish.".into());
                };
                let url = format!("https://github.com/{repo}/pulls");
                c.emit("publish", json!({ "url": url, "branch": format!("workshop/{}", &chat[..8]) })).await;
                Ok(json!({ "url": url }))
            }
        }
    }

    pub async fn events(&self, chat: &str, from: u64) -> mpsc::Receiver<Value> {
        let c = self.chat(chat).await;
        let (tx, rx) = mpsc::channel(256);
        let mut live = c.tx.subscribe();
        let past: Vec<Value> = c.events.lock().await.iter().skip(from as usize).cloned().collect();
        let mut next = from;
        let awake = c.awake.load(Ordering::SeqCst);
        tokio::spawn(async move {
            for ev in past {
                next = ev["n"].as_u64().unwrap_or(0) + 1;
                if tx.send(json!({ "event": ev })).await.is_err() {
                    return;
                }
            }
            let _ = tx.send(json!({ "ready": true, "awake": awake })).await;
            while let Ok(ev) = live.recv().await {
                if ev["n"].as_u64().unwrap_or(0) >= next {
                    next = ev["n"].as_u64().unwrap_or(0) + 1;
                    if tx.send(json!({ "event": ev })).await.is_err() {
                        return;
                    }
                }
            }
        });
        rx
    }
}

/// A short, made-up piece of work, so the chat view has something to show.
async fn script(c: Arc<Chat>, generation: u64, text: String, repo: Option<String>) {
    let alive = |c: &Chat| c.generation.load(Ordering::SeqCst) == generation;
    let pause = |ms| tokio::time::sleep(Duration::from_millis(ms));
    if !c.awake.swap(true, Ordering::SeqCst) {
        if let Some(r) = &repo {
            c.emit("status", json!({ "state": "cloning", "message": format!("Copying {r} from GitHub…") })).await;
            pause(900).await;
        }
        c.emit("status", json!({ "state": "starting", "message": "Starting the box…" })).await;
        pause(600).await;
    }
    c.emit("status", json!({ "state": "working", "message": "" })).await;
    pause(700).await;
    if !alive(&c) {
        return;
    }
    let short: String = text.chars().take(80).collect();
    let steps = [
        json!({ "type": "assistant", "message": { "content": [
            { "type": "text", "text": format!("This is the **preview**, so nothing real runs here. You asked:\n\n> {short}\n\nOn the server I'd start by looking around the project.") },
            { "type": "tool_use", "id": "t1", "name": "Glob", "input": { "pattern": "src/**/*.rs" } }
        ]}}),
        json!({ "type": "user", "message": { "content": [
            { "type": "tool_result", "tool_use_id": "t1", "content": "src/main.rs\nsrc/routes.rs\nsrc/store.rs" }
        ]}}),
        json!({ "type": "assistant", "message": { "content": [
            { "type": "tool_use", "id": "t2", "name": "Edit", "input": { "file_path": "/work/src/routes.rs", "old_string": "let x = 1;", "new_string": "let x = 2;" } }
        ]}}),
        json!({ "type": "user", "message": { "content": [
            { "type": "tool_result", "tool_use_id": "t2", "content": "The file /work/src/routes.rs has been updated." }
        ]}}),
        json!({ "type": "assistant", "message": { "content": [
            { "type": "tool_use", "id": "t3", "name": "Bash", "input": { "command": "cargo test", "description": "Run the tests" } }
        ]}}),
        json!({ "type": "user", "message": { "content": [
            { "type": "tool_result", "tool_use_id": "t3", "content": "running 12 tests\n............\ntest result: ok. 12 passed; 0 failed" }
        ]}}),
        json!({ "type": "assistant", "message": { "content": [
            { "type": "text", "text": "Done. In a real box I would now:\n\n1. Commit the change on the `workshop/…` branch\n2. Tell you what changed and why\n\nThen you press **Publish** to open a pull request." }
        ]}}),
        json!({ "type": "result", "subtype": "success", "duration_ms": 5200, "num_turns": 4, "total_cost_usd": 0.0 }),
    ];
    for s in steps {
        if !alive(&c) {
            return;
        }
        c.emit("claude", json!({ "msg": s })).await;
        pause(650).await;
    }
    if alive(&c) {
        c.emit("status", json!({ "state": "idle", "message": "" })).await;
    }
}
