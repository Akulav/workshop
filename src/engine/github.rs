//! GitHub: the account, the repository list, copying a repository into a box,
//! and publishing a box's work as a pull request.
//!
//! The GitHub token never enters a box. Publishing happens in a "clean room":
//! Workshop fetches the box's commits into a fresh bare repository of its
//! own and pushes from there, so nothing Claude wrote into `.git/config`
//! (hooks, `insteadOf`, credential helpers…) runs with the token.

use super::Engine;
use base64::Engine as _;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const API: &str = "https://api.github.com";

/// Call the GitHub API with curl. The token travels in curl's config on
/// stdin, so it never shows up in `ps`. Returns (HTTP status, JSON body).
async fn api(g: &Engine, method: &str, path: &str, token: &str, body: Option<&Value>) -> Result<(u16, Value), String> {
    let mut c = Command::new("curl");
    c.args(["--silent", "--show-error", "--max-time", "30", "--proto", "=https"])
        .args(["--request", method, "--write-out", "\n%{http_code}", "--config", "-"])
        .arg(format!("{API}{path}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let body_file = match body {
        Some(b) => {
            let f = g.data.join(format!("req-{}.json", rand::random::<u64>()));
            super::write_private(&f, b.to_string().as_bytes()).map_err(|e| e.to_string())?;
            c.args(["--header", "Content-Type: application/json", "--data-binary"]).arg(format!("@{}", f.display()));
            Some(f)
        }
        None => None,
    };
    let result = async {
        let mut child = c.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "curl isn't installed on the server. Install it (for example `apt install curl`) and try again."
                    .to_string()
            } else {
                format!("Couldn't start curl: {e}")
            }
        })?;
        let cfg = format!(
            "header = \"Authorization: Bearer {token}\"\n\
             header = \"Accept: application/vnd.github+json\"\n\
             header = \"X-GitHub-Api-Version: 2022-11-28\"\n\
             user-agent = \"workshop/{}\"\n",
            env!("CARGO_PKG_VERSION")
        );
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(cfg.as_bytes()).await.map_err(|e| e.to_string())?;
        }
        let out = tokio::time::timeout(Duration::from_secs(40), child.wait_with_output())
            .await
            .map_err(|_| "GitHub took too long to answer. Try again.".to_string())?
            .map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let (json_part, code) = text.rsplit_once('\n').unwrap_or(("", text.as_str()));
        let code: u16 = code.trim().parse().unwrap_or(0);
        if code == 0 {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "Couldn't reach GitHub ({}). Check the server's internet connection and try again.",
                err.trim()
            ));
        }
        Ok((code, serde_json::from_str(json_part).unwrap_or(Value::Null)))
    }
    .await;
    if let Some(f) = body_file {
        let _ = std::fs::remove_file(f);
    }
    result
}

pub async fn whoami(g: &Engine, token: &str) -> Result<String, String> {
    let (code, v) = api(g, "GET", "/user", token, None).await?;
    if code == 401 {
        return Err("GitHub didn't accept that token. Make a new one and paste it again.".into());
    }
    if code != 200 {
        return Err(format!("GitHub answered {code} when checking the token."));
    }
    v["login"].as_str().map(str::to_string).ok_or_else(|| "GitHub sent an unexpected answer.".into())
}

pub async fn repos(g: &Engine, token: &str) -> Result<Value, String> {
    let mut out = Vec::new();
    for page in 1..=5 {
        let (code, v) =
            api(g, "GET", &format!("/user/repos?per_page=100&sort=pushed&page={page}"), token, None).await?;
        if code == 401 {
            return Err("GitHub no longer accepts the saved token. Connect GitHub again in Settings.".into());
        }
        if code != 200 {
            return Err(format!("GitHub answered {code} when listing repositories."));
        }
        let list = v.as_array().cloned().unwrap_or_default();
        let n = list.len();
        for v in list {
            out.push(json!({
                "full_name": v["full_name"],
                "name": v["name"],
                "owner": v["owner"]["login"],
                "private": v["private"],
                "description": v["description"],
                "language": v["language"],
                "pushed_at": v["pushed_at"],
                "default_branch": v["default_branch"],
                "stars": v["stargazers_count"],
            }));
        }
        if n < 100 {
            break;
        }
    }
    Ok(Value::Array(out))
}

/// git with no system or user config, only https, and the token sent as a
/// header for github.com alone (never written to disk, not visible in `ps`).
fn git(g: &Engine, token: Option<&str>) -> Command {
    let home = g.data.join("githome");
    let _ = std::fs::create_dir_all(&home);
    let mut c = Command::new("git");
    c.env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into()))
        .env("HOME", &home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "/bin/false")
        .args(["-c", "protocol.allow=never", "-c", "protocol.https.allow=always"])
        .args(["-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false"])
        .kill_on_drop(true);
    if let Some(t) = token {
        let basic = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{t}"));
        c.env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "http.https://github.com/.extraHeader")
            .env("GIT_CONFIG_VALUE_0", format!("Authorization: Basic {basic}"));
    }
    c
}

async fn run(mut c: Command, what: &str, secs: u64) -> Result<String, String> {
    let out = tokio::time::timeout(Duration::from_secs(secs), c.output())
        .await
        .map_err(|_| format!("{what} took too long and was stopped."))?
        .map_err(|e| format!("{what} failed: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("").trim();
        Err(format!("{what} failed: {err}"))
    }
}

pub fn branch_for(chat: &str) -> String {
    format!("workshop/{}", &chat[..8])
}

/// Copy a repository into an empty folder and start the chat's own branch.
/// Returns (work branch, default branch).
pub async fn clone(g: &Engine, token: &str, repo: &str, dir: &Path, chat: &str) -> Result<(String, String), String> {
    let mut c = git(g, Some(token));
    c.args(["clone", "--quiet", "--depth", "50", "--no-tags"]).arg(format!("https://github.com/{repo}.git")).arg(dir);
    run(c, "Copying the repository from GitHub", 600).await.map_err(|e| {
        if e.contains("not found") || e.contains("403") {
            format!("GitHub didn't let Workshop copy {repo}. Check that the token can read it.")
        } else {
            e
        }
    })?;
    let mut c = git(g, None);
    c.arg("-C").arg(dir).args(["symbolic-ref", "--short", "HEAD"]);
    let default_branch = run(c, "Reading the default branch", 30).await?;
    let branch = branch_for(chat);
    let mut c = git(g, None);
    c.arg("-C").arg(dir).args(["checkout", "--quiet", "-b", &branch]);
    run(c, "Creating the work branch", 30).await?;
    Ok((branch, default_branch))
}

pub async fn publish(g: &Engine, chat: &str, token: &str, title: &str, body: &str) -> Result<String, String> {
    let b = super::boxes::get(g, chat).await;
    let meta = b.load_meta();
    let (Some(repo), Some(branch), Some(base)) = (meta.repo, meta.branch, meta.default_branch) else {
        return Err("This chat isn't connected to a repository, so there's nothing to publish.".into());
    };

    // Put the box to sleep first, so nothing in it can change the folder
    // between the check below and the fetch.
    super::boxes::sleep_now(g, chat, "Put to sleep to publish. Send a message to continue.").await?;

    // The box's .git must be a real folder: a `.git` file or link could point
    // git at somewhere else on the server.
    let source = b.dir.join("work").join(".git");
    let real_dir = std::fs::symlink_metadata(&source).map(|m| m.is_dir()).unwrap_or(false);
    if !real_dir {
        return Err("The box's git folder was replaced, so it can't be published safely. Start a new chat.".into());
    }

    let room = g.data.join("publish").join(chat);
    let _ = std::fs::remove_dir_all(&room);
    std::fs::create_dir_all(&room).map_err(|e| format!("Couldn't prepare publishing: {e}"))?;
    let mut c = git(g, None);
    c.arg("init").arg("--quiet").arg("--bare").arg(&room);
    run(c, "Preparing to publish", 30).await?;

    // Fetch only objects, without the token: upload-pack runs in the box's
    // repository, with hooks and fsmonitor turned off by `git()`.
    let mut c = git(g, None);
    c.args(["-c", "protocol.file.allow=always"])
        .arg("-C")
        .arg(&room)
        .args(["fetch", "--quiet", "--no-tags"])
        .arg(&source)
        .arg("+HEAD:refs/heads/out");
    run(c, "Collecting Claude's commits", 300).await?;

    let mut c = git(g, Some(token));
    c.arg("-C")
        .arg(&room)
        .args(["push", "--quiet", "--force"])
        .arg(format!("https://github.com/{repo}.git"))
        .arg(format!("refs/heads/out:refs/heads/{branch}"));
    run(c, "Sending the branch to GitHub", 600).await?;
    let _ = std::fs::remove_dir_all(&room);

    let title = if title.is_empty() { "Changes from Workshop" } else { title };
    let body = format!("{body}\n\n---\nMade in Workshop with Claude.").trim().to_string();
    let pr = json!({ "title": title, "head": branch, "base": base, "body": body });
    let (code, v) = api(g, "POST", &format!("/repos/{repo}/pulls"), token, Some(&pr)).await?;
    let url = if code == 201 {
        v["html_url"].as_str().map(str::to_string)
    } else if code == 422 {
        if v.to_string().contains("No commits between") {
            return Err("There's nothing new to publish yet. Ask Claude to commit its work first.".into());
        }
        // The pull request already exists: the push above updated it.
        let owner = repo.split('/').next().unwrap_or("");
        let (_, list) =
            api(g, "GET", &format!("/repos/{repo}/pulls?state=open&head={owner}:{branch}"), token, None).await?;
        list[0]["html_url"].as_str().map(str::to_string)
    } else {
        None
    };
    let Some(url) = url else {
        let why = v["message"].as_str().unwrap_or("no reason given");
        return Err(format!(
            "The branch {branch} is on GitHub, but the pull request couldn't be opened ({why}). \
             Make sure the token may create pull requests."
        ));
    };
    b.emit("publish", json!({ "url": url, "branch": branch })).await;
    Ok(url)
}
