//! The protocol between the web app and the guard.
//!
//! One JSON object per line over a Unix socket. The app sends an
//! [`Envelope`] (the shared token plus a [`Request`]); the guard answers with
//! one [`Reply`] line, except for `events`, which keeps the connection open
//! and sends one event per line (`{"event": ...}`) plus `{"ping": true}`
//! every 15 seconds.

#![allow(dead_code)]

use serde::{Deserialize, Serialize};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Longest request line either side accepts (a message plus JSON overhead).
pub const MAX_LINE: usize = 256 * 1024;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Envelope {
    pub token: String,
    #[serde(flatten)]
    pub req: Request,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SecretKind {
    Claude,
    Github,
}

/// Limits the app asks for. The guard clamps them to its own ceilings
/// (`/etc/workshop-guard/config.json`), so the app can never ask for more.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// RAM per box, in MB.
    pub mem_mb: u32,
    /// Processor threads per box (may be fractional).
    pub cpus: f32,
    /// Disk per box (repo, caches, build output), in MB.
    pub disk_mb: u32,
    /// Boxes running at the same time; the rest wait in a queue.
    pub max_parallel: u32,
    /// Minutes a box stays awake after Claude finishes, before it is put to sleep.
    pub idle_minutes: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { mem_mb: 3072, cpus: 2.0, disk_mb: 10240, max_parallel: 2, idle_minutes: 10 }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// Version, connected accounts, ceilings and running boxes.
    Status,
    SetSecret {
        kind: SecretKind,
        value: String,
    },
    ClearSecret {
        kind: SecretKind,
    },
    /// The GitHub repositories the connected account can see.
    Repos,
    /// A message from the user. Starts (or wakes) the chat's box first.
    Send {
        chat: String,
        text: String,
        repo: Option<String>,
        limits: Limits,
    },
    /// Stream the chat's events numbered `from` and up (0 for all).
    Events {
        chat: String,
        from: u64,
    },
    /// Stop Claude and put the box to sleep. The chat can continue later.
    Stop {
        chat: String,
    },
    /// Stop the box and delete everything in it.
    Delete {
        chat: String,
    },
    /// Push the box's work to a new branch and open a pull request.
    Publish {
        chat: String,
        title: String,
        body: String,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Reply {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Reply {
    pub fn ok(data: serde_json::Value) -> Self {
        Reply { ok: true, data: Some(data), error: None }
    }
    pub fn err(msg: impl Into<String>) -> Self {
        Reply { ok: false, data: None, error: Some(msg.into()) }
    }
}

/// Chat ids are made by the app: 16 lowercase hex characters.
pub fn valid_chat_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `owner/name` as GitHub allows it.
pub fn valid_repo(full: &str) -> bool {
    let mut parts = full.split('/');
    let (Some(owner), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let ok = |s: &str, max: usize| {
        !s.is_empty()
            && s.len() <= max
            && s != "."
            && s != ".."
            && !s.starts_with('-')
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    };
    ok(owner, 39) && ok(name, 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_ids() {
        assert!(valid_chat_id("0123456789abcdef"));
        assert!(!valid_chat_id("0123456789ABCDEF"));
        assert!(!valid_chat_id("../../etc/passwd"));
        assert!(!valid_chat_id(""));
    }

    #[test]
    fn repos() {
        assert!(valid_repo("Akulav/auto-node"));
        assert!(valid_repo("a/b.c_d-e"));
        assert!(!valid_repo("a/.."));
        assert!(!valid_repo("a/b/c"));
        assert!(!valid_repo("-x/y"));
        assert!(!valid_repo("a b/c"));
        assert!(!valid_repo("a"));
    }

    #[test]
    fn envelope_round_trip() {
        let e = Envelope { token: "t".into(), req: Request::Stop { chat: "0123456789abcdef".into() } };
        let s = serde_json::to_string(&e).unwrap();
        assert!(s.contains("\"op\":\"stop\""));
        let back: Envelope = serde_json::from_str(&s).unwrap();
        assert!(matches!(back.req, Request::Stop { .. }));
    }
}
