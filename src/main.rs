//! Workshop: chat with Claude and let it work on your GitHub projects in
//! sealed boxes on your own server. One program, an ordinary AutoNode
//! website: it serves the interface and, on Linux, makes the boxes itself
//! with unprivileged namespaces (`src/sandbox.rs`). No root, no installer.
//!
//! Made with ♥ by Akulav.

mod auth;
mod backend;
#[cfg(target_os = "linux")]
mod engine;
mod mock;
mod proto;
mod routes;
#[cfg(target_os = "linux")]
mod sandbox;
mod store;

use backend::Backend;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

const HELP: &str = "Workshop — chat with Claude and let it work on your GitHub projects in sealed boxes.

Usage: workshop [--version | --help]

Environment:
  PORT                  Port to listen on (AutoNode sets it). Default 8790.
  HOST                  Address to listen on. Default 127.0.0.1.
  DATA_DIR              Where chats and settings are kept. Default ./data.
                        Keep it outside the code folder on a server.
  WORKSHOP_PREVIEW=1    Use the preview engine: scripted replies, nothing
                        runs. Always on outside Linux.

Made with ♥ by Akulav";

pub fn data_dir() -> PathBuf {
    std::env::var_os("DATA_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("data"))
}

fn pick_backend(dir: &std::path::Path) -> Backend {
    let preview = std::env::var("WORKSHOP_PREVIEW").is_ok_and(|v| v == "1");
    #[cfg(target_os = "linux")]
    if !preview {
        // Boxes must not be able to read the app's memory through /proc.
        // SAFETY: prctl on our own process with constant arguments.
        unsafe {
            libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
        }
        match engine::Engine::new(dir) {
            Ok(e) => return Backend::Engine(e),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }
    let _ = (dir, preview);
    Backend::Preview(Arc::new(mock::Mock::default()))
}

fn main() {
    // `workshop __box` is the helper that becomes a sealed box. It must run
    // before any threads exist, so it comes before the async runtime.
    #[cfg(target_os = "linux")]
    if std::env::args().nth(1).as_deref() == Some("__box") {
        sandbox::run_helper();
    }
    match std::env::args().nth(1).as_deref() {
        Some("--version" | "-V") => return println!("workshop {}", proto::VERSION),
        Some("--help" | "-h") => return println!("{HELP}"),
        Some(other) => {
            eprintln!("Unknown option {other}.\n\n{HELP}");
            std::process::exit(2);
        }
        None => {}
    }
    // One thread is plenty for a personal app and keeps it light when idle.
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("async runtime");
    rt.block_on(serve());
}

async fn serve() {
    let dir = data_dir();
    let store = match store::Store::open(&dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    if let Some(code) = store.settings.lock().await.setup_code.clone() {
        let _ = store::write_atomic(&dir.join("setup-code.txt"), format!("{code}\n").as_bytes());
        println!("Workshop isn't set up yet. Setup code: {code}");
        println!("Open Workshop in a browser and enter it to choose your password.");
    }

    let engine = pick_backend(&dir);
    if engine.is_preview() {
        println!("Preview mode: chats get a scripted reply and nothing really runs.");
    }

    let state = Arc::new(routes::AppState { store, engine, lockouts: Default::default() });
    let app = routes::router(state);

    let port: u16 = std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8790);
    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let addr = format!("{host}:{port}");
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Couldn't listen on {addr}: {e}. Is another program using port {port}?");
            std::process::exit(1);
        }
    };
    println!("Workshop {} is at http://{addr} — made with ♥ by Akulav", proto::VERSION);
    let served = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(shutdown())
        .await;
    if let Err(e) = served {
        eprintln!("Workshop stopped: {e}");
        std::process::exit(1);
    }
}

async fn shutdown() {
    #[cfg(unix)]
    {
        let mut term =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
