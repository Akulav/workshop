<div align="center">

<img src="web/icon.svg" width="128" height="128" alt="Workshop logo">

# Workshop

**Chat with Claude and let it work on your GitHub projects, in sealed boxes on your own server, made by Akulav.**

Made to run on [AutoNode](https://github.com/Akulav/auto-node). One small Rust program, no root, no installer, nothing loaded from other servers.

[![Version](https://img.shields.io/github/v/release/Akulav/workshop?style=for-the-badge&label=version&color=d97757)](CHANGELOG.md)
[![Commits](https://img.shields.io/github/last-commit/Akulav/workshop/main?style=for-the-badge&label=updated)](https://github.com/Akulav/workshop/commits/main)
[![Build](https://img.shields.io/github/actions/workflow/status/Akulav/workshop/ci.yml?branch=main&style=for-the-badge&label=build)](https://github.com/Akulav/workshop/actions/workflows/ci.yml)

![Rust](https://img.shields.io/badge/Rust-%E2%89%A5%201.89-b7410e?style=flat-square&logo=rust&logoColor=white)
![Platform](https://img.shields.io/badge/server-Linux-5c6270?style=flat-square)
![License](https://img.shields.io/badge/license-source--available-5c6270?style=flat-square)

[What it does](#-what-it-does) · [How it stays safe](#-how-it-stays-safe) · [Install](#-install-on-autonode) · [Limits](#%EF%B8%8F-limits) · [Run it locally](#-run-it-on-your-own-computer) · [Docs](#-documentation)

### [⬇ Download the latest release](https://github.com/Akulav/workshop/releases/latest)

<sub>Every version is a <a href="https://github.com/Akulav/workshop/releases">GitHub Release</a> with its source archives (.zip, .tar.gz) and their SHA-256 checksums. AutoNode deploys straight from <code>main</code>.</sub>

</div>

---

## ✨ What it does

- **Talk with Claude directly.** A chat like claude.ai: ask questions, plan, or say "fix the login bug" and watch it work: every file it reads, every edit, every command and test, live.
- **Your GitHub projects, one click away.** Connect GitHub once and your repositories appear as cards. Pick one and Claude gets a fresh copy in its own box.
- **Several chats at once.** Each chat has its own box. Start a new one while another is still working; extras wait in a queue.
- **Publish when you're happy.** Claude commits on a `workshop/…` branch. The **Publish** button pushes it and opens a pull request. Nothing reaches your main branch until you merge it on GitHub.
- **Limits you choose.** Memory, processor threads and disk per box, how many boxes run at once, and when an idle box goes to sleep.
- **Uses nothing when idle.** A sleeping box is just a folder. The app is one small single-threaded process.
- **Phone-friendly**, light and dark mode, plain-language messages throughout.

## 🔒 How it stays safe

Workshop is an ordinary AutoNode website. It makes its boxes itself with Linux features any user may use (user namespaces and Landlock), so it never needs root. Each box:

- **has no network.** Its only way out is Workshop's filtering proxy, which looks every name up itself and connects only to the public internet on ports 443 and 80. Your server (`127.0.0.1`, so your websites and AutoNode's dashboard), your home network, link-local and other private addresses are refused, also when a name resolves to them.
- **sees only its own project.** Its root folder is built fresh: a read-only view of the system's programs (`/usr`), a few harmless `/etc` files, the project at `/work` and Claude's home. Website folders, `DATA_DIR`, AutoNode's settings and everything else simply aren't there.
- **can't look into other programs.** Landlock stops a box from reading the memory, environment or files of any program outside it, even ones of the same user.
- **can't gain privileges.** Inside, Claude is user 1000 with no capabilities and `no_new_privs`, so setuid programs don't help.
- **never holds your GitHub token.** Workshop copies the repository in and publishes from a clean copy of its own, so nothing Claude writes into `.git/config` runs with the token.
- **can't starve your websites.** Boxes run at the lowest processor and disk priority, on the threads you allow.
- **is checked at start-up.** Workshop starts a test box and makes sure it can't see `DATA_DIR`, AutoNode or a neighbouring program. If anything is off, boxes don't start and the app says why.

Give each website its own user in AutoNode for the strongest setup: then even a box that broke out of everything above would only reach Workshop's own files. Read [docs/SECURITY.md](docs/SECURITY.md) for the details and the known limits.

## 🚀 Install on AutoNode

You need AutoNode on Linux with **Node.js and npm**, **git** and **curl** (AutoNode servers have them). In a **Proxmox LXC container**, it should be unprivileged with **nesting** on.

1. **Add the website.** In AutoNode, add a website from this repository. AutoNode sees `Cargo.toml`, builds it and starts `./target/release/workshop`.
2. **Give it a data folder.** In the website's environment settings add:

   ```
   DATA_DIR=/var/lib/autonode/data/workshop
   ```

   (any folder outside the code folder that the website may write to). AutoNode updates sites with `git reset --hard`, so chats, accounts and settings must live outside the code.
3. **Open Workshop.** Enter the setup code from the website's log in AutoNode and choose a password (10 characters or more).
4. **Connect your accounts** in Settings → Accounts:
   - **Claude:** run `claude setup-token` on any computer with Claude Code, sign in, and paste the token.
   - **GitHub:** make a [fine-grained token](https://github.com/settings/personal-access-tokens/new) for the repositories you want, with **Contents** and **Pull requests** set to *Read and write*.

That's all. Claude Code is installed into `DATA_DIR` with the first chat and kept up to date. Updates to Workshop arrive like any other AutoNode site's.

## ⚙️ Limits

Set in Settings → Limits. The highest values are what the server has.

| Limit | Default | How it's kept |
| --- | --- | --- |
| Memory per box | 3 GB | Checked every 15 seconds; a box over it is stopped |
| Processor threads per box | 2 | The box only runs on that many threads, at the lowest priority |
| Disk per box | 10 GB | Checked every minute; a box over it is stopped |
| Boxes at the same time | 2 | The rest wait in a queue |
| Sleep after | 10 min idle | A sleeping box uses no memory |

For a hard cap on Workshop as a whole, set a **memory limit** for the site in AutoNode: it covers the app and all its boxes.

## 💻 Run it on your own computer

```bash
cargo run
```

Opens on <http://127.0.0.1:8790> in **preview mode**: any token is accepted, repositories are examples, and every message gets a scripted reply, so you can work on the interface on Windows, macOS or Linux. The setup code is printed in the terminal. Data goes to `./data`.

| Variable | Meaning | Default |
| --- | --- | --- |
| `PORT` | Port (AutoNode sets it) | `8790` |
| `HOST` | Address to listen on | `127.0.0.1` |
| `DATA_DIR` | Chats, accounts, settings, Claude Code | `./data` |
| `WORKSHOP_PREVIEW` | `1` for preview mode on Linux too | off (always on elsewhere) |

```bash
cargo fmt --check                                      # formatting
cargo test                                             # unit tests (and real boxes on Linux)
cargo clippy --all-targets                             # lints
cargo clippy --target x86_64-unknown-linux-gnu --all-targets   # also checks the Linux-only engine
```

## 🧯 Troubleshooting

- **"Boxes can't start on this server"** with *namespaces*: the server doesn't let ordinary users make user namespaces. Check on the server (inside the container, as root):

  ```bash
  sysctl user.max_user_namespaces kernel.unprivileged_userns_clone kernel.apparmor_restrict_unprivileged_userns
  ```

  `max_user_namespaces` must be above 0, `unprivileged_userns_clone` (older Debian) 1, and `apparmor_restrict_unprivileged_userns` (Ubuntu 23.10 and later) 0. In a Proxmox container, turn on **nesting** under the container's Options → Features.
- **"…has no Landlock"**: the kernel doesn't have Landlock turned on, and the server's `/proc` can't be made private for boxes, so Workshop refuses to run them. Proxmox, Debian 12+ and Ubuntu 22.04+ kernels have Landlock; check with `cat /sys/kernel/security/lsm`.
- **Installing Claude Code failed**: the website needs `npm` on its `PATH` and internet access. The message shows npm's last line.
- **A tool in the box can't download something**: boxes only reach the internet through the proxy, on ports 443 and 80. Tools that ignore `HTTPS_PROXY` (or use other ports, like `git://` or SSH) can't connect; use `https://` addresses.

## 📚 Documentation

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): the parts, the life of a box, where data lives
- [docs/SECURITY.md](docs/SECURITY.md): what is protected, how, and the known limits
- [docs/API.md](docs/API.md): the full HTTP API reference, every route with its input, answer and errors, and what it does, how and why, including the live chat stream
- [docs/RELEASING.md](docs/RELEASING.md): versions, the changelog, and how a tag becomes a GitHub Release with checksums
- [CLAUDE.md](CLAUDE.md): conventions for working on the code
- [CHANGELOG.md](CHANGELOG.md): release notes

## 🙏 Credits

- [Claude Code](https://claude.com/claude-code) by Anthropic does the work inside the boxes
- Built with [axum](https://github.com/tokio-rs/axum) and [Tokio](https://tokio.rs)

---

<div align="center">

**Made with ❤️ by [Akulav](https://github.com/Akulav)**

<sub>© 2026 Akulav. Source-available under the <a href="LICENSE">Akulav Source-Available License</a>.</sub>

</div>
