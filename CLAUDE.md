# CLAUDE.md

Notes for AI coding assistants working on Workshop (made by Akulav).

## What this is

A self-hosted place to chat with Claude and let it work on GitHub projects in sealed boxes. Two binaries from one crate: `workshop` (the web app, an ordinary AutoNode website) and `workshop-guard` (Linux only, installed once with root, the only part that creates boxes). See `docs/ARCHITECTURE.md` and `docs/SECURITY.md`.

## Rules

- **The guard is the security boundary.** Validate every request again in the guard (`proto::valid_chat_id`, `proto::valid_repo`, `Guard::clamp`), even though the app already did. Never give the app a way to choose paths, images, podman arguments or git URLs.
- **The GitHub token never enters a box**, and git never runs with the token inside a repository a box controls (see the clean-room publish in `src/guard/github.rs`). Secrets go through the environment or stdin, never command-line arguments.
- **Run programs without a shell** (`Command::new(..).arg(..)`).
- **All app data lives in `DATA_DIR`**, outside the code checkout, because AutoNode updates with `git reset --hard`.
- **Idle cost matters** (a 4-thread server shared with websites): no polling loops on the server, the app is single-threaded, the guard exits when idle.
- **No build step for the interface.** `web/app.js` builds the page with `h()`; never `innerHTML` with data. No inline `style` attributes: the CSP blocks them, so add a class in `web/app.css`. Design tokens live in `:root` with the dark-mode block.
- **Plain language in the interface.** Errors are full sentences that say what to do.
- **Keep the preview guard (`src/mock.rs`) in step** with the real guard's answers, so the interface can be worked on anywhere.
- **Branding:** keep "Made with ♥ by Akulav" in the sidebar, sign-in screen, Settings → About, CLI help, installer and README.

## Commands

```bash
cargo run                                                       # app on :8790 with the preview guard
cargo test
cargo clippy --all-targets
cargo clippy --target x86_64-unknown-linux-gnu --all-targets    # also checks the Linux-only guard
bash -n deploy/*.sh                                             # installer syntax
```

The interface files are built into release binaries (`include_str!`); debug builds (`cargo run`) read `web/` from disk, so a reload shows changes.

## Release

Bump `version` in `Cargo.toml`, add a `CHANGELOG.md` section `## [x.y.z] - date` (say **the guard changed** if `src/guard*`, `src/proto.rs` or `deploy/` changed), commit `Cargo.lock`, push a `vx.y.z` tag. AutoNode deploys from `main`.
