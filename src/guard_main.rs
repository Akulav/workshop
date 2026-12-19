//! `workshop-guard`: the only part of Workshop that can create boxes.
//!
//! Installed once with root by `deploy/install-guard.sh`; runs as its own
//! `workshop` user, started by systemd when the app first connects to its
//! socket, and exits again after a while with nothing to do.

mod proto;

#[cfg(target_os = "linux")]
mod guard;

#[cfg(target_os = "linux")]
#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let arg = std::env::args().nth(1).unwrap_or_default();
    match arg.as_str() {
        "serve" | "" => {
            if let Err(e) = guard::run().await {
                eprintln!("workshop-guard: {e}");
                std::process::exit(1);
            }
        }
        "--version" | "version" => println!("workshop-guard {}", proto::VERSION),
        _ => {
            eprintln!("Usage: workshop-guard [serve|version]\nMade with ♥ by Akulav");
            std::process::exit(2);
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    let _ = proto::VERSION;
    eprintln!(
        "workshop-guard only runs on Linux. On this computer, start the app with `cargo run` \
         and it uses a preview guard instead."
    );
    std::process::exit(1);
}
