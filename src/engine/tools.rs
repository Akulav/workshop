//! The programs boxes use that don't come with the server: Claude Code,
//! installed by the app with npm into `DATA_DIR/tools` and refreshed daily,
//! plus finding Node.js so boxes can run it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};
use tokio::process::Command;
use tokio::sync::Mutex;

const PACKAGE: &str = "@anthropic-ai/claude-code";
const REFRESH: Duration = Duration::from_secs(24 * 3600);

pub struct Tools {
    pub dir: PathBuf,
    data: PathBuf,
    install: Mutex<()>,
    refreshing: AtomicBool,
}

/// Find a program on the app's PATH (AutoNode puts Node.js's folder there).
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file())
}

/// Node.js's install folder (the one with `bin/node`), if it isn't under /usr,
/// which boxes already see.
pub fn node_prefix() -> Option<PathBuf> {
    let node = std::fs::canonicalize(which("node")?).ok()?;
    let prefix = node.parent()?.parent()?.to_path_buf();
    if prefix.starts_with("/usr") { None } else { Some(prefix) }
}

/// The folder holding `node` as boxes see it (for their PATH).
pub fn node_bin_dir() -> Option<PathBuf> {
    let node = std::fs::canonicalize(which("node")?).ok()?;
    node.parent().map(Path::to_path_buf)
}

impl Tools {
    pub fn new(data: &Path) -> Tools {
        Tools {
            dir: data.join("tools"),
            data: data.to_path_buf(),
            install: Mutex::new(()),
            refreshing: AtomicBool::new(false),
        }
    }

    pub fn claude(&self) -> PathBuf {
        self.dir.join("node_modules/.bin/claude")
    }

    pub fn installed(&self) -> bool {
        self.claude().exists()
    }

    pub fn version(&self) -> Option<String> {
        let pkg = std::fs::read(self.dir.join("node_modules").join(PACKAGE).join("package.json")).ok()?;
        let v: serde_json::Value = serde_json::from_slice(&pkg).ok()?;
        v["version"].as_str().map(str::to_string)
    }

    fn marker(&self) -> PathBuf {
        self.dir.join(".installed")
    }

    async fn npm_install(&self) -> Result<(), String> {
        let npm = which("npm").ok_or(
            "npm isn't on the website's PATH, so Workshop can't install Claude Code. \
             Make sure Node.js is installed with npm on the server.",
        )?;
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("Couldn't create {}: {e}", self.dir.display()))?;
        let home = self.data.join("npm-home");
        let _ = std::fs::create_dir_all(&home);
        let mut c = Command::new(npm);
        c.args(["install", "--no-audit", "--no-fund", "--omit=dev", "--prefix"])
            .arg(&self.dir)
            .arg(format!("{PACKAGE}@latest"))
            .env("HOME", &home)
            .env("npm_config_cache", self.data.join("npm-cache"))
            .env("npm_config_update_notifier", "false")
            .kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(900), c.output())
            .await
            .map_err(|_| "Installing Claude Code took too long. Check the server's internet connection.".to_string())?
            .map_err(|e| format!("Couldn't run npm: {e}"))?;
        if !out.status.success() || !self.installed() {
            let err = String::from_utf8_lossy(&out.stderr);
            let last = err.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
            return Err(format!("Installing Claude Code failed: {last}"));
        }
        let _ = std::fs::write(self.marker(), crate::proto::VERSION);
        Ok(())
    }

    /// Make sure Claude Code is installed (installing it the first time),
    /// and refresh it in the background once a day.
    pub async fn ensure(self: &std::sync::Arc<Self>) -> Result<PathBuf, String> {
        if !self.installed() {
            let _lock = self.install.lock().await;
            if !self.installed() {
                self.npm_install().await?;
            }
            return Ok(self.claude());
        }
        let stale = std::fs::metadata(self.marker())
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_none_or(|age| age > REFRESH);
        if stale && !self.refreshing.swap(true, Ordering::SeqCst) {
            let me = self.clone();
            tokio::spawn(async move {
                let _lock = me.install.lock().await;
                if let Err(e) = me.npm_install().await {
                    eprintln!("Updating Claude Code: {e}");
                    // Try again tomorrow rather than on every message.
                    let _ = std::fs::write(me.marker(), crate::proto::VERSION);
                }
                me.refreshing.store(false, Ordering::SeqCst);
            });
        }
        Ok(self.claude())
    }
}
