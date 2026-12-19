//! Starts real boxes and checks their walls from the inside. Linux only.
//!
//! Needs unprivileged user namespaces. Where they're turned off the test is
//! skipped, unless `WORKSHOP_SANDBOX_TEST=1` (as in CI), where it must run.

#![cfg(target_os = "linux")]

use serde_json::json;
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("workshop-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for sub in ["work", "home", "secret-neighbour"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    std::fs::write(dir.join("secret-neighbour/token.txt"), "s3cret").unwrap();
    dir
}

/// A pretend proxy: answers every connection's "PING" with "PONG".
fn fake_proxy(path: &Path) {
    let listener = UnixListener::bind(path).unwrap();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut c) = conn else { continue };
            std::thread::spawn(move || {
                let mut buf = [0u8; 4];
                if c.read_exact(&mut buf).is_ok() && &buf == b"PING" {
                    let _ = c.write_all(b"PONG");
                }
            });
        }
    });
}

/// Run `script` with bash in a box. Returns None if this machine can't make boxes.
fn run_box(dir: &Path, share_proc: bool, script: &str, extra_env: &[(&str, String)]) -> Option<(i32, String)> {
    let mut env = vec![("PATH".to_string(), "/usr/bin:/bin".to_string())];
    env.extend(extra_env.iter().map(|(k, v)| (k.to_string(), v.clone())));
    let spec = json!({
        "work": dir.join("work"),
        "home": dir.join("home"),
        "read_only": [],
        "proxy_socket": dir.join("proxy.sock"),
        "cpus": [0],
        "tmp_mb": 64,
        "share_proc": share_proc,
        "env": env,
        "argv": ["/bin/bash", "-c", script],
    });
    let out = Command::new(env!("CARGO_BIN_EXE_workshop"))
        .arg("__box")
        .env_clear()
        .env("WORKSHOP_BOX_SPEC", spec.to_string())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let code = out.status.code().unwrap_or(-1);
    if code == 126 && stderr.contains("namespaces") && std::env::var("WORKSHOP_SANDBOX_TEST").is_err() {
        eprintln!("skipped: {stderr}");
        return None;
    }
    Some((code, format!("{}{stderr}", String::from_utf8_lossy(&out.stdout))))
}

fn walls(share_proc: bool) {
    let dir = scratch(if share_proc { "shared" } else { "fresh" });
    fake_proxy(&dir.join("proxy.sock"));
    // A program of the same user outside the box; the box must not see into it.
    let mut neighbour = Command::new("sleep").arg("60").env("NEIGHBOUR_SECRET", "s3cret").spawn().unwrap();
    let checks = r#"
set -u
fail() { echo "FAIL: $1"; exit 1; }
[ "$(id -u)" = 1000 ] || fail "uid is $(id -u)"
[ "$(hostname)" = workshop ] || fail "hostname"
[ "$PWD" = /work ] || fail "cwd is $PWD"
echo hello > /work/out.txt || fail "can't write /work"
echo hi > /home/box/x || fail "can't write home"
echo hi > /tmp/x || fail "can't write /tmp"
! touch /usr/x 2>/dev/null || fail "/usr is writable"
! touch /etc/x 2>/dev/null || fail "/etc is writable"
! touch /x 2>/dev/null || fail "/ is writable"
! grep -q -v -E '^(root|box):' /etc/passwd || fail "server users visible"
! test -e "$SCRATCH/secret-neighbour/token.txt" || fail "server folder visible"
# No network but the relay to the proxy.
! timeout 3 bash -c 'echo > /dev/tcp/1.1.1.1/80' 2>/dev/null || fail "direct internet works"
! timeout 3 bash -c 'echo > /dev/tcp/10.0.0.1/80' 2>/dev/null || fail "private network works"
exec 3<>/dev/tcp/127.0.0.1/3128 || fail "relay not listening"
printf PING >&3
read -r -n4 -t 5 reply <&3 || true
[ "${reply:-}" = PONG ] || fail "relay answered '${reply:-}'"
exec 3>&-
# The neighbour, if this /proc shows it at all.
! cat /proc/$NEIGHBOUR/environ >/dev/null 2>&1 || fail "neighbour environment readable"
! ls /proc/$NEIGHBOUR/root/ >/dev/null 2>&1 || fail "neighbour root reachable"
! ls /proc/$NEIGHBOUR/cwd/ >/dev/null 2>&1 || fail "neighbour cwd reachable"
! kill -0 $NEIGHBOUR 2>/dev/null || fail "neighbour can be signalled"
# setuid can't be regained.
grep -q '^NoNewPrivs:[[:space:]]*1' /proc/self/status || fail "no_new_privs not set"
echo ALL-OK
"#;
    let env = [("NEIGHBOUR", neighbour.id().to_string()), ("SCRATCH", dir.display().to_string())];
    let result = run_box(&dir, share_proc, checks, &env);
    let _ = neighbour.kill();
    let _ = neighbour.wait();
    let Some((code, out)) = result else { return };
    assert!(code == 0 && out.contains("ALL-OK"), "box checks failed (exit {code}):\n{out}");
    assert_eq!(std::fs::read_to_string(dir.join("work/out.txt")).unwrap(), "hello\n");
    if share_proc {
        assert!(out.contains("shared /proc"), "expected the shared /proc notice:\n{out}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn walls_with_fresh_proc() {
    walls(false);
}

#[test]
fn walls_with_shared_proc() {
    walls(true);
}

#[test]
fn exit_code_passes_through() {
    let dir = scratch("exit");
    fake_proxy(&dir.join("proxy.sock"));
    if let Some((code, _)) = run_box(&dir, false, "exit 7", &[]) {
        assert_eq!(code, 7);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
