//! Everything the app keeps, in `DATA_DIR` (outside the code checkout, so
//! AutoNode's updates never touch it).
//!
//! - `settings.json` — password hash, session secret, limits, setup code
//! - `chats.json`    — the chat list (titles, repositories, times)
//!
//! Account tokens are not here: the engine keeps them in `secrets.json`.

use crate::proto::Limits;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tokio::sync::Mutex;

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Settings {
    #[serde(default)]
    pub password_hash: Option<String>,
    #[serde(default)]
    pub session_secret: String,
    #[serde(default)]
    pub setup_code: Option<String>,
    #[serde(default)]
    pub limits: Limits,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Chat {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub repo: Option<String>,
    pub created: u64,
    pub updated: u64,
}

pub struct Store {
    dir: PathBuf,
    pub settings: Mutex<Settings>,
    pub chats: Mutex<Vec<Chat>>,
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut b);
    hex::encode(b)
}

/// Atomic write: temp file, fsync, rename. Private to the app's user.
pub fn write_atomic(path: &Path, body: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension(format!("tmp{}", random_hex(4)));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    f.write_all(body)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>, String> {
    match std::fs::read(path) {
        Ok(b) => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|e| format!("{} is damaged ({e}). Restore it from a backup or delete it.", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Couldn't read {}: {e}", path.display())),
    }
}

impl Store {
    pub fn open(dir: &Path) -> Result<Store, String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't create DATA_DIR {}: {e}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let mut settings: Settings = read_json(&dir.join("settings.json"))?.unwrap_or_default();
        let mut changed = false;
        if settings.session_secret.len() < 64 {
            settings.session_secret = random_hex(32);
            changed = true;
        }
        if settings.password_hash.is_none() && settings.setup_code.is_none() {
            let c = random_hex(4).to_uppercase();
            settings.setup_code = Some(format!("{}-{}", &c[..4], &c[4..]));
            changed = true;
        }
        let chats: Vec<Chat> = read_json(&dir.join("chats.json"))?.unwrap_or_default();
        let store = Store { dir: dir.to_path_buf(), settings: Mutex::new(settings.clone()), chats: Mutex::new(chats) };
        if changed {
            store.write_settings(&settings)?;
        }
        Ok(store)
    }

    pub fn write_settings(&self, s: &Settings) -> Result<(), String> {
        let body = serde_json::to_vec_pretty(s).map_err(|e| e.to_string())?;
        write_atomic(&self.dir.join("settings.json"), &body).map_err(|e| format!("Couldn't save settings: {e}"))
    }

    pub fn write_chats(&self, c: &[Chat]) -> Result<(), String> {
        let body = serde_json::to_vec_pretty(c).map_err(|e| e.to_string())?;
        write_atomic(&self.dir.join("chats.json"), &body).map_err(|e| format!("Couldn't save the chat list: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_secret_and_setup_code_once() {
        let dir = std::env::temp_dir().join(format!("workshop-test-{}", random_hex(6)));
        let a = Store::open(&dir).unwrap();
        let s1 = a.settings.try_lock().unwrap().clone();
        assert_eq!(s1.session_secret.len(), 64);
        assert!(s1.setup_code.as_ref().unwrap().len() == 9);
        let b = Store::open(&dir).unwrap();
        let s2 = b.settings.try_lock().unwrap().clone();
        assert_eq!(s1.session_secret, s2.session_secret);
        assert_eq!(s1.setup_code, s2.setup_code);
        let _ = std::fs::remove_dir_all(dir);
    }
}
