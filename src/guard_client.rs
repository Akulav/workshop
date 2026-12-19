//! Talking to the guard: over its Unix socket on the server, or to the
//! in-process preview guard (`mock.rs`) on any other computer.

use crate::mock::Mock;
use crate::proto::Request;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::mpsc;

pub enum GuardConn {
    Preview(Arc<Mock>),
    #[cfg(unix)]
    Socket {
        path: std::path::PathBuf,
        token_file: std::path::PathBuf,
    },
}

#[cfg(unix)]
const NOT_RUNNING: &str = "The guard isn't installed or isn't reachable. On the server, run \
`sudo bash deploy/install-guard.sh` in the Workshop folder once (see the README), then restart Workshop in AutoNode.";

impl GuardConn {
    pub fn is_preview(&self) -> bool {
        matches!(self, GuardConn::Preview(_))
    }

    /// One request, one answer. Returns the `data` of a successful reply.
    pub async fn call(&self, req: Request) -> Result<Value, String> {
        match self {
            GuardConn::Preview(m) => m.call(req).await,
            #[cfg(unix)]
            GuardConn::Socket { path, token_file } => socket::call(path, token_file, req).await,
        }
    }

    /// The chat's events from number `from`, then live ones. Each item is a
    /// guard line: `{"event": …}`, `{"ready": …}`, `{"ping": true}` or `{"error": …}`.
    pub async fn events(&self, chat: &str, from: u64) -> Result<mpsc::Receiver<Value>, String> {
        match self {
            GuardConn::Preview(m) => Ok(m.events(chat, from).await),
            #[cfg(unix)]
            GuardConn::Socket { path, token_file } => socket::events(path, token_file, chat, from).await,
        }
    }
}

#[cfg(unix)]
mod socket {
    use super::NOT_RUNNING;
    use crate::proto::{Envelope, Reply, Request};
    use serde_json::Value;
    use std::path::Path;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixStream;
    use tokio::sync::mpsc;

    async fn open(path: &Path, token_file: &Path, req: Request) -> Result<UnixStream, String> {
        // Read every time: re-running the installer takes effect without a restart.
        let token = std::fs::read_to_string(token_file).map_err(|_| NOT_RUNNING.to_string())?.trim().to_string();
        let mut s = tokio::time::timeout(Duration::from_secs(10), UnixStream::connect(path))
            .await
            .map_err(|_| "The guard is taking too long to start. Try again in a moment.".to_string())?
            .map_err(|_| NOT_RUNNING.to_string())?;
        let mut line = serde_json::to_string(&Envelope { token, req }).map_err(|e| e.to_string())?;
        line.push('\n');
        s.write_all(line.as_bytes()).await.map_err(|_| NOT_RUNNING.to_string())?;
        Ok(s)
    }

    pub async fn call(path: &Path, token_file: &Path, req: Request) -> Result<Value, String> {
        // Copying a repository or publishing can take minutes.
        let limit = match req {
            Request::Publish { .. } => 900,
            _ => 120,
        };
        let s = open(path, token_file, req).await?;
        let mut r = BufReader::new(s);
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(limit), r.read_line(&mut line))
            .await
            .map_err(|_| "The guard didn't answer in time. Try again.".to_string())?
            .map_err(|e| format!("Lost the connection to the guard: {e}"))?;
        let reply: Reply = serde_json::from_str(&line)
            .map_err(|_| "The guard sent an answer Workshop doesn't understand. Update both parts.".to_string())?;
        if reply.ok {
            Ok(reply.data.unwrap_or(Value::Null))
        } else {
            Err(reply.error.unwrap_or_else(|| "The guard refused without saying why.".into()))
        }
    }

    pub async fn events(
        path: &Path,
        token_file: &Path,
        chat: &str,
        from: u64,
    ) -> Result<mpsc::Receiver<Value>, String> {
        let s = open(path, token_file, Request::Events { chat: chat.to_string(), from }).await?;
        let (tx, rx) = mpsc::channel(256);
        tokio::spawn(async move {
            let mut lines = BufReader::new(s).lines();
            loop {
                // The guard pings every 15 s; silence for a minute means it's gone.
                let next = tokio::time::timeout(Duration::from_secs(60), lines.next_line()).await;
                let Ok(Ok(Some(l))) = next else { break };
                let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
                if tx.send(v).await.is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }
}
