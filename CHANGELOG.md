# Changelog

All notable changes to Workshop. It updates itself through AutoNode.

## [Unreleased]

### Changed

- README in the shared layout (section order, Credits).

## [0.0.3] - 2026-12-21

Documentation and release tooling only: the program is unchanged.

### Added

- GitHub releases: pushing a `vX.Y.Z` tag publishes the source code (.zip, .tar.gz) and `workshop-X.Y.Z-SHA256SUMS.txt`, with this changelog's section as the notes. The convention is shared by every Akulav web app: [docs/RELEASING.md](docs/RELEASING.md).
- [docs/API.md](docs/API.md): every HTTP route and the live event stream, what each does, how and why, with the real limits (memory up to the machine's RAM, disk up to 100 GB, 1–4 parallel boxes, 1–240 minutes idle).

### Changed

- CI (`ci.yml`) has the shared **Version** job (Cargo.toml and this changelog agree) next to **Checks** (rustfmt, Clippy with warnings as errors, the tests including the sandbox ones, a release build and the web script).
- README in the shared layout (icon, badges, download link, documentation list, troubleshooting).

## [0.0.2] - 2026-12-19

**No more guard, installer or root.** Workshop now makes its sealed boxes itself.

- **Boxes without root:** each chat's box is made with unprivileged Linux namespaces (user, mount, PID, network, IPC, UTS) and Landlock, by the app itself. Podman, the `workshop` user, the firewall rules and `install-guard.sh` are gone: add the site in AutoNode, set `DATA_DIR`, done.
- **Filtering proxy:** boxes have no network of their own. Their only way out is a proxy in the app that connects to the public internet on ports 443 and 80 and refuses your server, its websites and your home network, also when a name resolves to them.
- **Self-test:** at start-up the app starts a test box and checks it can't see `DATA_DIR`, AutoNode or a neighbouring program. If it can, boxes don't start and Settings → About says why.
- **Claude Code is installed automatically** into `DATA_DIR/tools` with the first chat, and refreshed daily.
- **Limits:** memory per box is checked every 15 seconds (set a memory limit for the site in AutoNode for a hard total); processor threads are whole threads.
- **Publishing** puts the box to sleep first.
- **Tests that start real boxes** and check their walls from inside, run in CI on every push.

**Upgrading from 0.0.1:** remove the old guard with `sudo bash deploy/uninstall-guard.sh --purge` from a 0.0.1 checkout (or `systemctl disable --now workshop-guard.socket workshop-guard-firewall.service`), then reconnect your accounts in Settings: they were kept by the guard.

## [0.0.1] - 2026-12-19

First version.

- **Chat with Claude** in the browser: live replies, every file read, edit, command and test shown as it happens, and messages you can send while it works.
- **GitHub:** connect with a fine-grained token, pick a repository from cards, and **Publish** Claude's branch as a pull request.
- **Sealed boxes:** one rootless Podman container per chat, run by a separate guard service. Boxes reach the internet only: not the server, its websites or your home network. The installer tests this before turning the guard on.
- **Limits:** memory, processor threads and disk per box, boxes at once and sleep-after-idle in Settings, within ceilings set by the installer. Boxes always get the lowest processor and disk priority.
- **Nothing running when idle:** boxes sleep and wake where they left off; the guard starts on demand and exits when idle.
- **Preview guard** for working on the interface on any computer.
- Sign-in with a setup code, Argon2id password, lockouts, sign out everywhere.
