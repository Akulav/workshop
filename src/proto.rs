//! The requests the interface makes of the engine (or of the preview
//! engine), and the checks every request goes through.

use serde::{Deserialize, Serialize};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SecretKind {
    Claude,
    Github,
}

/// Limits from Settings. The engine clamps them to what the machine has.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// RAM per box, in MB (checked every 15 seconds).
    pub mem_mb: u32,
    /// Processor threads per box.
    pub cpus: f32,
    /// Disk per box (project, caches, build output), in MB.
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
    /// Version, connected accounts, ceilings, awake boxes, whether boxes work here.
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
    fn request_round_trip() {
        let r = Request::Stop { chat: "0123456789abcdef".into() };
        let s = serde_json::to_string(&r).unwrap();
        assert!(s.contains("\"op\":\"stop\""));
        let back: Request = serde_json::from_str(&s).unwrap();
        assert!(matches!(back, Request::Stop { .. }));
    }
}
