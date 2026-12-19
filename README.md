<div align="center">

<img src="web/icon.svg" width="112" height="112" alt="Workshop logo">

# Workshop

**Chat with Claude and let it work on your GitHub projects, in sealed boxes on your own server.**

Made to run on [AutoNode](https://github.com/Akulav/auto-node). One small Rust program for the app, one for the guard, nothing loaded from other servers.

![Rust](https://img.shields.io/badge/Rust-%E2%89%A5%201.89-b7410e?style=flat-square&logo=rust&logoColor=white)
![Platform](https://img.shields.io/badge/server-Linux-5c6270?style=flat-square)
![License](https://img.shields.io/badge/license-source--available-5c6270?style=flat-square)

[What it does](#-what-it-does) · [How it stays safe](#-how-it-stays-safe) · [Install](#-install-on-autonode) · [Limits](#%EF%B8%8F-limits) · [Run it locally](#-run-it-on-your-own-computer) · [Docs](#-documentation)

</div>

---

## ✨ What it does

- **Talk with Claude directly.** A chat like claude.ai: ask questions, plan, or say "fix the login bug" and watch it work: every file it reads, every edit, every command and test, live.
- **Your GitHub projects, one click away.** Connect GitHub once and your repositories appear as cards. Pick one and Claude gets a fresh copy in its own box.
- **Several chats at once.** Each chat has its own box. Start a new one while another is still working; extras wait in a queue.
- **Publish when you're happy.** Claude commits on a `workshop/…` branch. The **Publish** button pushes it and opens a pull request. Nothing reaches your main branch until you merge it on GitHub.
- **Limits you choose.** Memory, processor threads and disk per box, how many boxes run at once, and when an idle box goes to sleep.
- **Uses nothing when idle.** A sleeping box uses no memory. The guard stops itself when nothing is happening and systemd wakes it on the next request. The app is one small process.
- **Phone-friendly**, light and dark mode, plain-language messages throughout.

## 🔒 How it stays safe

Workshop has two parts, and only the second one can create boxes:

| Part | Runs as | Can do |
| --- | --- | --- |
| **The app** (`workshop`) | an ordinary AutoNode website (`autonode` user) | Show the interface, keep the chat list, ask the guard for things |
| **The guard** (`workshop-guard`) | its own `workshop` user, started by systemd on demand | Create and stop boxes, keep the Claude and GitHub tokens, publish |

Each box is a rootless Podman container that:

- **can't see your websites or AutoNode.** A firewall rule lets the guard's user reach the internet only: not this server (so not `127.0.0.1:3001…` or the dashboard on `:7070`) and not your home network. The installer tests this and refuses to start if a box can reach either.
- **can't see your files.** It only has its own project folder. The guard's sandbox hides `/var/lib/autonode`, `/etc/autonode`, `/opt/autonode`, `/root` and `/home` entirely, and other users' processes too.
- **runs as nobody important.** Inside the box Claude is user 1000, which on the server is an unused sub-id that owns nothing, with no capabilities and no way to gain privileges. Your Proxmox container is unprivileged on top of that.
- **never holds your GitHub token.** The guard copies the repository in and publishes from a clean copy of its own, so nothing Claude writes into `.git/config` can run with the token.
- **can't starve your websites.** Boxes run at the lowest processor and disk priority, inside a memory total set by systemd.

Read [docs/SECURITY.md](docs/SECURITY.md) for the details and the known limits.

## 🚀 Install on AutoNode

You need AutoNode on Linux with systemd. In a **Proxmox LXC container** it must be unprivileged, with **nesting** on and access to `/dev/net/tun` (the installer tells you exactly what to add if it's missing).

1. **Add the website.** In AutoNode, add a website from this repository. AutoNode sees `Cargo.toml`, builds both programs, and starts `./target/release/workshop`.
2. **Install the guard, once, with root.** In the website's folder:

   ```bash
   sudo bash /var/lib/autonode/sites/<name>/deploy/install-guard.sh
   ```

   It installs Podman, creates the `workshop` user, writes the firewall rules, builds the box image, tests that boxes are sealed, and turns on the guard. To use other ceilings, set them first, for example `WORKSHOP_TOTAL_MEM=8G WORKSHOP_MAX_PARALLEL=3`.
3. **Point the app at a data folder.** In the website's settings in AutoNode, add the environment variable:

   ```
   DATA_DIR=/var/lib/workshop-app
   ```

   Then restart the website. `DATA_DIR` lives outside the code folder, so AutoNode's updates (`git reset --hard`) never touch your chats or settings.
4. **Open Workshop.** Enter the setup code from the website's log in AutoNode and choose a password (10 characters or more).
5. **Connect your accounts** in Settings → Accounts:
   - **Claude:** run `claude setup-token` on any computer with Claude Code, sign in, and paste the token.
   - **GitHub:** make a [fine-grained token](https://github.com/settings/personal-access-tokens/new) for the repositories you want, with **Contents** and **Pull requests** set to *Read and write*.

**Updating:** AutoNode updates the app by itself. When a release says the guard changed, run `install-guard.sh` again. Settings → About shows if the two versions differ.

**Removing:** `sudo bash deploy/uninstall-guard.sh` keeps boxes and accounts; add `--purge` to delete them too.

## ⚙️ Limits

Two layers, so the app can never ask for more than you allowed on the server:

| Where | What | Default |
| --- | --- | --- |
| Installer (ceilings) | `WORKSHOP_TOTAL_MEM`: all boxes together | 6G |
| | `WORKSHOP_BOX_MEM_MB`, `WORKSHOP_BOX_CPUS`, `WORKSHOP_BOX_DISK_MB` | 4096, threads − 1, 20480 |
| | `WORKSHOP_MAX_PARALLEL` | 2 |
| Settings → Limits | Memory, threads and disk per box, boxes at once, sleep after | 3 GB, 2, 10 GB, 2, 10 min |

Websites always win: boxes get processor and disk time only when your sites don't need it.

## 💻 Run it on your own computer

```bash
cargo run
```

Opens on <http://127.0.0.1:8790> with the **preview guard**: any token is accepted, repositories are examples, and every message gets a scripted reply, so you can work on the interface on Windows, macOS or Linux. The setup code is printed in the terminal. Data goes to `./data`.

| Variable | Meaning | Default |
| --- | --- | --- |
| `PORT` | Port (AutoNode sets it) | `8790` |
| `HOST` | Address to listen on | `127.0.0.1` |
| `DATA_DIR` | Chats and settings | `./data` |
| `WORKSHOP_GUARD` | Guard socket, or `preview` | Linux: `/run/workshop-guard/guard.sock`; elsewhere: `preview` |
| `WORKSHOP_GUARD_TOKEN` | File with the guard token | `/etc/workshop-guard-client/token` |

```bash
cargo test                                             # unit tests
cargo clippy --all-targets                             # lints
cargo clippy --target x86_64-unknown-linux-gnu --all-targets   # also checks the Linux-only guard
```

## 📚 Documentation

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): the parts, the protocol between them, the life of a box
- [docs/SECURITY.md](docs/SECURITY.md): what is protected, how, and the known limits
- [CHANGELOG.md](CHANGELOG.md)

## Troubleshooting

- **"The guard isn't installed or isn't reachable"**: run `install-guard.sh`, then restart the website in AutoNode so it joins the `workshop-clients` group. `systemctl status workshop-guard.socket` should be *active (listening)*.
- **A box stops right away**: `journalctl -u workshop-guard` shows podman's message. If podman says `newuidmap` failed, check `/etc/subuid` has a `workshop:` line (the installer adds one).
- **Settings → Limits says per-box limits aren't enforced**: the container didn't hand the memory or CPU controller to the guard. The totals from the installer still apply. On Proxmox, cgroup v2 (the default since Proxmox 7) is needed.
- **Boxes are slow to start or use a lot of disk**: Podman may have fallen back to the `vfs` storage driver. `runuser -u workshop -- podman info --format '{{.Store.GraphDriverName}}'` should say `overlay`.

---

<div align="center">

Made with ♥ by Akulav · [License](LICENSE)

</div>
