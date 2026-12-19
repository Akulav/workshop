//! Workshop: chat with Claude and let it work on your GitHub projects in
//! sealed boxes on your own server. This is the web app, an ordinary AutoNode
//! website; the boxes are made by the separate guard (`src/guard_main.rs`).
//!
//! Made with ♥ by Akulav.

mod auth;
mod guard_client;
mod mock;
mod proto;
mod routes;
mod store;

use guard_client::GuardConn;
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
  WORKSHOP_GUARD        Path of the guard's socket, or \"preview\" for the
                        built-in preview guard. Default on Linux:
                        /run/workshop-guard/guard.sock; elsewhere: preview.
  WORKSHOP_GUARD_TOKEN  File with the guard token.
                        Default /etc/workshop-guard-client/token.

Made with ♥ by Akulav";

pub fn data_dir() -> PathBuf {
    std::env::var_os("DATA_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("data"))
}

fn pick_guard() -> GuardConn {
    let choice = std::env::var("WORKSHOP_GUARD").unwrap_or_default();
    if choice == "preview" || (choice.is_empty() && !cfg!(target_os = "linux")) {
        return GuardConn::Preview(Arc::new(mock::Mock::default()));
    }
    #[cfg(unix)]
    {
        let path = if choice.is_empty() { "/run/workshop-guard/guard.sock".to_string() } else { choice };
        let token_file =
            std::env::var("WORKSHOP_GUARD_TOKEN").unwrap_or_else(|_| "/etc/workshop-guard-client/token".into());
        GuardConn::Socket { path: path.into(), token_file: token_file.into() }
    }
    #[cfg(not(unix))]
    {
        eprintln!("A real guard needs Linux; using the preview guard.");
        GuardConn::Preview(Arc::new(mock::Mock::default()))
    }
}

// One thread is plenty for a personal app and keeps it light when idle.
#[tokio::main(flavor = "current_thread")]
async fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--version" | "-V") => return println!("workshop {}", proto::VERSION),
        Some("--help" | "-h") => return println!("{HELP}"),
        Some(other) => {
            eprintln!("Unknown option {other}.\n\n{HELP}");
            std::process::exit(2);
        }
        None => {}
    }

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

    let guard = pick_guard();
    if guard.is_preview() {
        println!("Using the preview guard: chats get a scripted reply and nothing really runs.");
    }

    let state = Arc::new(routes::AppState { store, guard, lockouts: Default::default() });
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
