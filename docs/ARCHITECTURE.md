# Architecture

Workshop is two Rust programs from one crate:

```
 Browser ──https──► AutoNode proxy :443 ──► workshop (the app)            user: autonode
                                             │  axum, one thread
                                             │  DATA_DIR: settings.json, chats.json
                                             │
                                             │ Unix socket /run/workshop-guard/guard.sock
                                             │ (group workshop-clients, shared token)
                                             ▼
                                  systemd ─► workshop-guard (the guard)    user: workshop
                                  socket      │  starts on demand, exits after 10 idle minutes
                                  activation  │  /var/lib/workshop-guard: secrets, boxes
                                             │
                                             ├─► podman run … wsbox-<chat>  (claude -p, stream-json)
                                             ├─► git clone / fetch / push   (clean room)
                                             └─► curl api.github.com        (repos, pull requests)
```

## Source layout

| File | Responsibility |
| --- | --- |
| `src/main.rs` | The app: environment, startup, setup code |
| `src/routes.rs` | HTTP: page, JSON API, live chat stream (server-sent events), auth gate, security headers |
| `src/auth.rs` | Argon2id passwords, HMAC-signed session cookies, sign-in lockouts |
| `src/store.rs` | `DATA_DIR` files, written atomically |
| `src/guard_client.rs` | Talking to the guard over its socket (or to the preview guard) |
| `src/mock.rs` | The preview guard: same answers, scripted chats, nothing runs |
| `src/proto.rs` | The protocol both programs share, and input validation |
| `src/guard_main.rs` | The guard's entry point (Linux only) |
| `src/guard/mod.rs` | Socket server, token check, settings, secrets, idle exit |
| `src/guard/boxes.rs` | Box life cycle, podman, event log, queue, idle sleep, disk limit |
| `src/guard/github.rs` | GitHub API via curl, cloning, clean-room publishing |
| `src/guard/cgroup.rs` | Moving the guard into a child cgroup so boxes can get their own limits |
| `web/` | The interface: `index.html`, `app.js`, `app.css`, `icon.svg`, built into the app binary |
| `deploy/` | `install-guard.sh`, `uninstall-guard.sh`, the box image (`Containerfile`) |

## The protocol

One JSON object per line. The app sends `{"token": "...", "op": "...", ...}`; the guard answers with one line, `{"ok": true, "data": ...}` or `{"ok": false, "error": "A full sentence."}`. Operations: `status`, `set_secret`, `clear_secret`, `repos`, `send`, `events`, `stop`, `delete`, `publish` (see `src/proto.rs`).

`events` keeps the connection open: the guard sends the chat's stored events from number `from`, then `{"ready": true}`, then new events as they happen, with `{"ping": true}` every 15 seconds. The app forwards them to the browser as server-sent events with the event number as the `id`, so a browser that reconnects carries on from `Last-Event-ID`.

## Events

Each chat's events are kept by the guard in `boxes/<chat>/events.jsonl`, numbered from 0:

| `kind` | Fields | Meaning |
| --- | --- | --- |
| `user` | `text` | A message you sent |
| `claude` | `msg` | One line of Claude Code's `stream-json` output (assistant text and tool calls, tool results, the final `result`); long strings cut at 20,000 characters |
| `status` | `state`, `message` | `queued`, `cloning`, `starting`, `working`, `idle`, `asleep`, `error` |
| `publish` | `url`, `branch` | A pull request was opened or updated |

## Life of a box

1. **First message.** The app sends `send`. The guard writes the `user` event, and if the box is asleep, starts waking it.
2. **Queue.** If `max_parallel` boxes are awake, the box waits (`queued`) until one goes to sleep.
3. **Clone (first time only).** As the `workshop` user, `git clone --depth 50` with the token sent as an HTTP header from the environment, then `git checkout -b workshop/<id>`. Then `podman unshare chown` hands the folders to the box's user.
4. **Start.** `podman run -i --rm` with the limits, `--cgroup-parent` inside the guard's cgroup, the project at `/work` and Claude's home at `/home/box`, running `claude -p --input-format stream-json --output-format stream-json --dangerously-skip-permissions` (the box is the permission boundary) and `--resume <session>` after the first time. The Claude token goes in through the environment.
5. **Talk.** Messages are written to Claude's stdin as `stream-json` user messages, also while it works (it reads them between steps). Its output becomes `claude` events.
6. **Sleep.** After `idle_minutes` without a message, the guard closes stdin. Claude exits normally, the container is removed, and the folder stays. The next message starts at step 4 with `--resume`.
7. **Stop** kills the container (`podman kill`). **Delete** stops it and removes the folder.

Every 60 seconds the guard measures each awake box's folder (`podman unshare du`). A box over its disk limit is stopped, with a message saying why.

## Publishing

1. Check that the box's `work/.git` is a real folder, not a link or a `gitdir:` file.
2. `git init --bare` a fresh repository in `publish/<chat>`, owned by the guard.
3. Fetch `HEAD` from the box's repository into it (`safe.directory` for that one call: the box's files belong to another user).
4. Push from the fresh repository to `workshop/<id>` on GitHub with `--force`, then open a pull request against the default branch, or find the one already open.

The box's own `.git/config` never applies to a command that has the token.

## Idle cost

- The app: one process, one thread, a few MB of memory. No timers on the server; the page refreshes the status every 30 seconds only while it's visible.
- The guard: not running unless something happened in the last 10 minutes or a box is awake.
- A sleeping box: a folder on disk.
