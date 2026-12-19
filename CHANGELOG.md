# Changelog

All notable changes to Workshop. The app updates itself through AutoNode; when a
release says **the guard changed**, run `sudo bash deploy/install-guard.sh` again.

## [0.0.1] - 2026-12-19

First version.

- **Chat with Claude** in the browser: live replies, every file read, edit, command and test shown as it happens, and messages you can send while it works.
- **GitHub:** connect with a fine-grained token, pick a repository from cards, and **Publish** Claude's branch as a pull request.
- **Sealed boxes:** one rootless Podman container per chat, run by a separate guard service. Boxes reach the internet only: not the server, its websites or your home network. The installer tests this before turning the guard on.
- **Limits:** memory, processor threads and disk per box, boxes at once and sleep-after-idle in Settings, within ceilings set by the installer. Boxes always get the lowest processor and disk priority.
- **Nothing running when idle:** boxes sleep and wake where they left off; the guard starts on demand and exits when idle.
- **Preview guard** for working on the interface on any computer.
- Sign-in with a setup code, Argon2id password, lockouts, sign out everywhere.
