//! What answers the interface's requests: the real engine on Linux, or the
//! preview engine (`mock.rs`) anywhere else, so the interface can be worked
//! on from any computer.

use crate::mock::Mock;
use crate::proto::Request;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::mpsc;

pub enum Backend {
    Preview(Arc<Mock>),
    #[cfg(target_os = "linux")]
    Engine(Arc<crate::engine::Engine>),
}

impl Backend {
    pub fn is_preview(&self) -> bool {
        matches!(self, Backend::Preview(_))
    }

    pub async fn call(&self, req: Request) -> Result<Value, String> {
        match self {
            Backend::Preview(m) => m.call(req).await,
            #[cfg(target_os = "linux")]
            Backend::Engine(e) => e.call(req).await,
        }
    }

    /// The chat's events from number `from`, then live ones. Each item is
    /// `{"event": …}` or `{"ready": …}`.
    pub async fn events(&self, chat: &str, from: u64) -> mpsc::Receiver<Value> {
        match self {
            Backend::Preview(m) => m.events(chat, from).await,
            #[cfg(target_os = "linux")]
            Backend::Engine(e) => e.events(chat, from).await,
        }
    }
}
