# CLAUDE.md

Notes for AI coding assistants working on Workshop (made by Akulav).

## What this is

A self-hosted place to chat with Claude and let it work on GitHub projects in sealed boxes. One binary, an ordinary AutoNode website with no root: on Linux it makes boxes itself by re-running as `workshop __box` (unprivileged namespaces + Landlock, `src/sandbox.rs`), and boxes reach the internet only through its filtering proxy (`src/engine/proxy.rs`). See `docs/ARCHITECTURE.md` and `docs/SECURITY.md`.

## Rules

- **The box is the security boundary.** Validate every request in the engine (`proto::valid_chat_id`, `proto::valid_repo`, `Engine::clamp`). Never let a box or a request choose paths, programs, mounts or git URLs. Anything added to a box's root (`build_root`) must be read-only unless it is the box's own folder.
- **Keep `tests/sandbox.rs` passing and growing.** Any change to `src/sandbox.rs` or the proxy needs a check from inside a real box; CI runs them on Linux.
- **`/proc` is usually shared with boxes** (systemd and LXC block a fresh one), so Landlock is required there and nothing secret may go on a command line. The app stays non-dumpable.
- **The GitHub token never enters a box**, and git never runs with the token inside a repository a box controls (see the clean-room publish in `src/engine/github.rs`). Secrets go through the environment or stdin, never command-line arguments.
- **Run programs without a shell** (`Command::new(..).arg(..)`).
- **All app data lives in `DATA_DIR`**, outside the code checkout, because AutoNode updates with `git reset --hard`.
- **Idle cost matters** (a 4-thread server shared with websites): no polling beyond the 15-second check of awake boxes, the app is single-threaded, sleeping boxes are just folders.
- **No build step for the interface.** `web/app.js` builds the page with `h()`; never `innerHTML` with data. No inline `style` attributes: the CSP blocks them, so add a class in `web/app.css`. Design tokens live in `:root` with the dark-mode block.
- **Plain language in the interface.** Errors are full sentences that say what to do.
- **Keep the preview engine (`src/mock.rs`) in step** with the real engine's answers, so the interface can be worked on anywhere.
- **Branding:** keep "Made with ♥ by Akulav" in the sidebar, sign-in screen, Settings → About, CLI help and README.

## Commands

```bash
cargo run                                                       # app on :8790 in preview mode
cargo test                                                      # on Linux also starts real boxes
cargo clippy --all-targets
cargo clippy --target x86_64-unknown-linux-gnu --all-targets    # also checks the Linux-only engine and sandbox
```

The interface files are built into release binaries (`include_str!`); debug builds (`cargo run`) read `web/` from disk, so a reload shows changes.

## Release

The shared convention is in [docs/RELEASING.md](docs/RELEASING.md): bump `version` in `Cargo.toml` (and commit `Cargo.lock`), turn `## [Unreleased]` into `## [x.y.z] - YYYY-MM-DD` in `CHANGELOG.md`, check with `bash .github/scripts/version.sh`, commit as `vx.y.z: <summary>`, tag `vx.y.z` and push both. `.github/workflows/release.yml` re-runs CI, verifies the tag and publishes the GitHub Release (GitHub's source archives plus `workshop-x.y.z-SHA256SUMS.txt`). AutoNode deploys from `main`. Keep `docs/API.md` in step with every route or engine answer you add or change.
