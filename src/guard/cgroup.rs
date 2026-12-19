//! Make room for boxes inside the guard's own cgroup.
//!
//! systemd gives the guard its cgroup (`Delegate=yes`), with the totals the
//! installer chose (`MemoryMax`, `CPUWeight=1`, …). cgroup v2 only lets a
//! cgroup hand limits to children when no process sits in it directly, so the
//! guard moves itself into `<own>/guard`, turns on the controllers it was
//! given, and boxes go in `<own>/boxes/<box>` with their own limits.

use std::fs;
use std::path::Path;

const ROOT: &str = "/sys/fs/cgroup";

/// Returns the cgroup path (relative to the cgroup root) to give podman as
/// `--cgroup-parent`, or None if the guard's cgroup isn't delegated to it.
pub fn prepare() -> Option<String> {
    let own = fs::read_to_string("/proc/self/cgroup").ok()?;
    // cgroup v2: a single line "0::/system.slice/workshop-guard.service"
    let mut rel = own.lines().find_map(|l| l.strip_prefix("0::"))?.trim().to_string();
    if rel.ends_with("/guard") {
        rel.truncate(rel.len() - "/guard".len());
    }
    if rel.is_empty() || rel == "/" {
        return None;
    }
    let base = Path::new(ROOT).join(rel.trim_start_matches('/'));

    let guard = base.join("guard");
    let boxes = base.join("boxes");
    fs::create_dir_all(&guard).ok()?;
    fs::create_dir_all(&boxes).ok()?;
    fs::write(guard.join("cgroup.procs"), std::process::id().to_string()).ok()?;

    let available = fs::read_to_string(base.join("cgroup.controllers")).unwrap_or_default();
    // One at a time: a controller the container may not use (often `io` in
    // LXC) must not stop the others.
    let mut enabled = 0;
    for c in ["memory", "pids", "cpu", "io"] {
        if !available.split_whitespace().any(|a| a == c) {
            continue;
        }
        let on = format!("+{c}");
        if fs::write(base.join("cgroup.subtree_control"), &on).is_ok()
            && fs::write(boxes.join("cgroup.subtree_control"), &on).is_ok()
        {
            enabled += 1;
        }
    }
    if enabled == 0 {
        return None;
    }
    Some(format!("{}/boxes", rel.trim_end_matches('/')))
}
