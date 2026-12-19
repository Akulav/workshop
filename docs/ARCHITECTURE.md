# Architecture

Workshop is one Rust program, run by AutoNode as an ordinary website. On Linux it makes its boxes itself, without root, by running its own program again as a box helper.

```
 Browser ──https──► AutoNode proxy :443 ──► workshop (the app)                 the website's user
                                             │  axum + the engine, one thread
                                             │  DATA_DIR: settings, chats, secrets, boxes, tools
                                             │
                                             ├─► workshop __box  (one per awake chat)
                                             │     new user, mount, PID, network, IPC, UTS namespaces
                                             │     + Landlock, nice 19, idle disk priority
                                             │     └─► claude -p --input-format stream-json …
                                             │           /work = the project, no network but
                                             │           127.0.0.1:3128 ──relay──► proxy.sock ─┐
                                             │                                                  │
                                             ├─◄── filtering proxy (per box, in the app) ◄──────┘
                                             │       public internet only, ports 443 and 80
                                             ├─► git clone / fetch / push   (clean room, outside boxes)
                                             ├─► curl api.github.com        (repos, pull requests)
                                             └─► npm install                (Claude Code into DATA_DIR/tools)
```

## Source layout

| File | Responsibility |
| --- | --- |
| `src/main.rs` | Start-up: the `__box` helper, options, setup code, choosing the engine or the preview |
| `src/routes.rs` | HTTP: page, JSON API, live chat stream (server-sent events), auth gate, security headers |
| `src/auth.rs` | Argon2id passwords, HMAC-signed session cookies, sign-in lockouts |
| `src/store.rs` | `settings.json` and `chats.json` in `DATA_DIR`, written atomically |
| `src/backend.rs` | The engine on Linux, or the preview elsewhere |
| `src/mock.rs` | The preview engine: same answers, scripted chats, nothing runs |
| `src/proto.rs` | The requests the interface makes, and input validation |
| `src/sandbox.rs` | The box helper: namespaces, the box's root folder, Landlock, the proxy relay (Linux only) |
| `src/engine/mod.rs` | Accounts, limits, the start-up self-test, request handling (Linux only) |
| `src/engine/boxes.rs` | Box life cycle, event log, queue, idle sleep, memory and disk checks |
| `src/engine/proxy.rs` | The filtering proxy boxes use to reach the internet |
| `src/engine/github.rs` | GitHub API via curl, cloning, clean-room publishing |
| `src/engine/tools.rs` | Installing and updating Claude Code with npm, finding Node.js |
| `tests/sandbox.rs` | Starts real boxes and checks their walls from inside (Linux) |
| `web/` | The interface: `index.html`, `app.js`, `app.css`, `icon.svg`, built into the binary |

## Data

Everything lives in `DATA_DIR`, outside the code folder, because AutoNode updates with `git reset --hard`.

| Path | What |
| --- | --- |
| `settings.json` | Password hash, session key, setup code, limits |
| `chats.json` | Chat titles and repositories |
| `secrets.json` | Claude and GitHub tokens (mode 0600) |
| `boxes/<chat>/work/` | The project (the box's `/work`) |
| `boxes/<chat>/home/` | Claude's home: its conversation, caches, tools it installed (`/home/box`) |
| `boxes/<chat>/meta.json` | Repository, branch, Claude's session id |
| `boxes/<chat>/events.jsonl` | Everything shown in the chat |
| `tools/` | Claude Code, installed with npm |
| `publish/<chat>/` | The clean room used while publishing |

## Events

Each chat's events are numbered from 0:

| `kind` | Fields | Meaning |
| --- | --- | --- |
| `user` | `text` | A message you sent |
| `claude` | `msg` | One line of Claude Code's `stream-json` output (assistant text and tool calls, tool results, the final `result`); long strings cut at 20,000 characters |
| `status` | `state`, `message` | `queued`, `cloning`, `starting`, `working`, `idle`, `asleep`, `error` |
| `publish` | `url`, `branch` | A pull request was opened or updated |

The browser gets them as server-sent events with the number as the `id`, so after a dropped connection it carries on from `Last-Event-ID`.

## A box

`workshop __box` reads a JSON spec from its environment and:

1. makes itself non-dumpable, dies with the app (`PR_SET_PDEATHSIG`), sets nice 19 and the idle disk class, and keeps to the allowed processor threads;
2. makes new user, mount, PID, network, IPC and UTS namespaces, mapping user 1000 inside to the app's own user;
3. forks the box's PID 1, which builds a new root on a small tmpfs: read-only binds of `/usr` (and `/bin`, `/lib`… or their links), a few `/etc` files, Node.js and Claude Code; read-write `/work` and `/home/box`; private `/tmp`, `/dev` and `/dev/shm`; and `/proc`. Then `pivot_root` into it and drop the old root;
4. brings up the loopback device, enters a Landlock domain and starts the relay from `127.0.0.1:3128` to the proxy socket mounted at `/run/workshop/proxy.sock`;
5. runs the command with `no_new_privs`, a clean environment and `/work` as its folder, reaps every process, and exits with the command's code.

**`/proc`:** a fresh `/proc` for the box's PID namespace is tried first. The kernel refuses it when parts of the server's `/proc` are covered, as with systemd's `ProtectKernelTunables` (AutoNode's sites have it) and LXC's lxcfs. Then the server's `/proc` is shared, and Landlock is what keeps the box out of other programs' entries. Without Landlock the box refuses to start.

## Life of a chat

1. **First message.** The `user` event is written; if the box is asleep, it starts waking.
2. **Queue.** If `max_parallel` boxes are awake, it waits (`queued`) until one sleeps.
3. **First time only:** Claude Code is installed into `DATA_DIR/tools`, and the repository is cloned with the token sent as an HTTP header from the environment, then `git checkout -b workshop/<id>`.
4. **Start.** The app opens the box's proxy socket and starts the helper running `claude -p --input-format stream-json --output-format stream-json --dangerously-skip-permissions` (the box is the permission boundary), with `--resume <session>` after the first time. The Claude token goes in through the environment.
5. **Talk.** Messages are written to Claude's stdin, also while it works. Its output becomes `claude` events.
6. **Sleep.** After `idle_minutes` without a message, stdin is closed, Claude exits normally and the box ends; the folder stays. The next message starts at step 4.
7. **Stop** kills the helper, which takes the whole box with it. **Delete** stops it and removes the folder.

Every 15 seconds the app adds up the memory of each awake box's processes, and every minute it measures its folder. A box over a limit is stopped, with a message saying why.

## Publishing

1. Put the box to sleep, so nothing in it can change its files during the next steps.
2. Check that `work/.git` is a real folder, not a link or a `gitdir:` file.
3. `git init --bare` a fresh repository in `publish/<chat>`.
4. Fetch `HEAD` from the box's repository into it, without the token, hooks or fsmonitor.
5. Push from the fresh repository to `workshop/<id>` on GitHub with `--force`, then open a pull request against the default branch, or find the one already open.

## Idle cost

- The app: one process, one thread, a few MB of memory. A 15-second timer checks awake boxes and does nothing else. The page refreshes the status every 30 seconds only while it's visible.
- A sleeping box: a folder on disk.
- Claude Code is refreshed at most once a day, and only when a box starts.
