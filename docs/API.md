# API reference

Every HTTP route of Workshop, checked against the router in `src/routes.rs` and the engine requests in `src/proto.rs` and `src/engine/mod.rs`. For each route: who may call it, its input, its answer and errors, and what it does, how it works and why it exists.

Contents: [Conventions](#conventions) · [Pages](#pages) · [Signing in](#signing-in) · [Status and limits](#status-and-limits) · [Accounts](#accounts) · [Repositories](#repositories) · [Chats](#chats) · [The live chat stream](#the-live-chat-stream) · [The engine](#the-engine-behind-the-api)

## Conventions

**Where.** One process serves the page and the API on `HOST:PORT` (`127.0.0.1:8790` by default; AutoNode sets `PORT` and puts it behind its proxy). Everything under `/api` is JSON and answered with `Cache-Control: no-store`.

**Who may call.** There is one owner and one password. Every `/api` route needs the `workshop_session` cookie except `GET /api/session`, `POST /api/setup` and `POST /api/login`. The cookie is `<expiry>.<random id>.<HMAC-SHA256>` signed with a session secret kept in `DATA_DIR`, valid 30 days, `HttpOnly; SameSite=Strict` (and `Secure` when AutoNode's proxy says the visitor came over HTTPS). Rotating the secret signs every browser out.

**CSRF.** Every request other than `GET`/`HEAD` must carry `X-Workshop: 1`, and when the browser sends an `Origin`, its host must equal `Host`. Otherwise: `403 Requests must come from the Workshop page.` A cross-site page can send neither, so it can't make your browser act. Why both: the custom header alone already forces a CORS preflight that Workshop never answers; the origin check is a second lock.

**Visitor address.** Behind AutoNode (a loopback peer), the last `X-Forwarded-For` entry, the one AutoNode's proxy added; otherwise the peer address. It is used only for sign-in lockouts.

**Errors.** `{ "error": "<a full sentence that says what to do>" }`. `400` bad input, `401` sign in (or wrong password), `403` not from the Workshop page, `404` no such chat or account type, `409` already set up, `429` too many wrong passwords, `502` the engine refused or failed (its message is already a sentence for you, e.g. "Connect GitHub first, in Settings.").

**Security headers** on every answer: `Content-Security-Policy: default-src 'self'; style-src 'self'; script-src 'self'; frame-ancestors 'none'; base-uri 'none'; object-src 'none'; form-action 'none'` (no inline scripts or styles at all), `X-Frame-Options: DENY`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `Cross-Origin-Opener-Policy`/`-Resource-Policy: same-origin` and a `Permissions-Policy` that turns off camera, microphone, location and payment.

**Preview mode.** On Windows and macOS, and on Linux with `WORKSHOP_PREVIEW=1`, the same routes are answered by the preview engine (`src/mock.rs`): any token is accepted, repositories are examples and messages get scripted replies. Answers have the same shape, so the interface can be worked on anywhere.

## Pages

| Method | Path | Answer |
| --- | --- | --- |
| GET | `/` | `web/index.html` |
| GET | `/app.js`, `/app.css`, `/icon.svg` | the interface |
| GET | anything else | `404 Not found` (plain text) |

The interface is compiled into release binaries (`include_str!`), so a deploy is one file and nothing is read from disk at run time; debug builds (`cargo run`) read `web/` on each request so a reload shows changes. All are sent with `Cache-Control: no-cache`.

## Signing in

| Method | Path | Auth | Body | Answer |
| --- | --- | --- | --- | --- |
| GET | `/api/session` | open | | `{ setup_needed, signed_in, preview }` |
| POST | `/api/setup` | open | `{ code, password }` | `{ ok }` and the cookie |
| POST | `/api/login` | open | `{ password }` | `{ ok }` and the cookie |
| POST | `/api/logout` | signed in | | `{ ok }`, clears the cookie |
| POST | `/api/logout-all` | signed in | | `{ ok }`, signs every browser out |
| POST | `/api/password` | signed in | `{ current, new }` | `{ ok }` and a new cookie |

- **`GET /api/session`** tells the page which screen to show.
- **`POST /api/setup`** sets the password the first time. On first start Workshop prints a setup code in its log (what AutoNode shows) and writes it to `DATA_DIR/setup-code.txt`; the code is compared in constant time, case-insensitively. Why: between deploying and setting a password, anyone who can reach the site could otherwise claim it, and this app can change your code. `409` once set up. The file is deleted afterwards.
- **Passwords** need 10 or more characters (at most 512 bytes) and are hashed with Argon2id (random salt) on a blocking thread, so hashing never stalls the single-threaded server.
- **Lockouts** per address (`src/auth.rs`): after 5 wrong tries (setup code, password or current password) a minute's wait, after 10 fifteen minutes, after 20 an hour (`429` with the wait). A success clears the count; entries are forgotten after an hour.
- **`logout-all`** rotates the session secret, so every cookie stops verifying. **`password`** checks the current password (`401`), stores the new hash and rotates the secret too: everyone else is signed out and this browser gets a fresh cookie.

## Status and limits

| Method | Path | Body | Answer |
| --- | --- | --- | --- |
| GET | `/api/status` | | `{ version, preview, limits, engine, engine_error }` |
| PUT | `/api/limits` | `{ mem_mb, cpus, disk_mb, max_parallel, idle_minutes }` | `{ limits }` |

- **`engine`** is the engine's own status: `{ version, claude, github, ceiling, awake, sandbox, claude_code }`: whether a Claude token is saved, the connected GitHub login, the highest limits this machine allows (`ceiling`), the chats whose boxes are awake, the result of the start-up sandbox self-test (`sandbox`, including whether `/proc` is shared with boxes) and the installed Claude Code version. If the engine can't answer, `engine` is `null` and `engine_error` says why.
- **Limits** apply to boxes started afterwards. Each value is clamped to the ceiling: memory 512 MB up to the machine's RAM, threads 1 up to its threads (rounded), disk 1 GB up to 100 GB, boxes at once 1–4, sleep after 1–240 minutes (the engine clamps once more when a box starts). Defaults: 3 GB, 2 threads, 10 GB, 2 boxes, 10 minutes. How they are kept: memory is checked every 15 seconds and disk every minute, and a box over either is stopped; threads by CPU affinity at the lowest priority; boxes beyond `max_parallel` wait in a queue. Why: Workshop shares a small server with websites and must never starve them.

## Accounts

| Method | Path | Body | Answer |
| --- | --- | --- | --- |
| POST | `/api/accounts/claude` | `{ token }` | `{ github }` |
| POST | `/api/accounts/github` | `{ token }` | `{ github }`: the login |
| DELETE | `/api/accounts/claude` · `/api/accounts/github` | | `{ ok }` |

- **Claude**: a token from `claude setup-token`; it must start with `sk-ant-`. **GitHub**: a fine-grained token with *Contents* and *Pull requests* read and write; Workshop calls GitHub's `/user` to check it and stores the login. Any other kind is `404`.
- Tokens may hold no spaces, quotes, backslashes or non-ASCII characters (at most 4096): they are handed to `curl` through a config on stdin, never on a command line, where any program could read them from `/proc`.
- **Where they go**: `DATA_DIR`, readable by Workshop alone. The Claude token is given to Claude Code inside a box through the environment. **The GitHub token never enters a box**: Workshop copies repositories in and publishes from a clean copy of its own.

## Repositories

| Method | Path | Answer |
| --- | --- | --- |
| GET | `/api/repos` | `[{ full_name, name, owner, private, description, language, pushed_at, default_branch, stars }]` |

The repositories the GitHub token can see, most recently pushed first, up to 500 (5 pages of 100 from GitHub's `/user/repos`). `502` when GitHub isn't connected or no longer accepts the token. Why: the home screen shows them as cards, so starting work on a project is one click.

## Chats

A chat is a conversation with Claude, optionally about one repository. Each chat has its own box: a sealed folder with a copy of the repository where Claude Code runs. The chat list lives in `DATA_DIR` (`src/store.rs`); the box and its event log live in the engine.

| Method | Path | Body | Answer |
| --- | --- | --- | --- |
| GET | `/api/chats` | | `[chat]`, newest first |
| POST | `/api/chats` | `{ repo?: "owner/name" }` | `chat` |
| PATCH | `/api/chats/:id` | `{ title }` | `chat` |
| DELETE | `/api/chats/:id` | | `{ ok }` |
| POST | `/api/chats/:id/messages` | `{ text }` | `chat` |
| POST | `/api/chats/:id/stop` | | `{ ok }` |
| POST | `/api/chats/:id/publish` | `{ title?, body? }` | `{ url }` |
| GET | `/api/chats/:id/events?from=0` | | Server-Sent Events, see below |

- **`chat`** is `{ id, title, repo, created, updated }` (times in milliseconds). `id` is 16 lowercase hex characters made by Workshop; anything else is `404` before it reaches the engine, so a request can never name a path.
- **Creating** checks `repo` against GitHub's naming rules (`owner/name`, no `..`, no leading `-`); the title is the repository's name, or "New chat". Nothing is started yet.
- **Renaming** trims the title to 80 characters (`400` when empty).
- **Sending a message** (up to 100,000 characters) starts or wakes the chat's box with the current limits: the first time, it installs Claude Code into `DATA_DIR` if needed and copies the repository from GitHub, then Claude Code works on the message. It answers as soon as the message is accepted; the work is followed on the [stream](#the-live-chat-stream). The first message of a chat without a repository becomes its title. `502` if no Claude token is saved.
- **Stop** ends Claude's current turn and puts the box to sleep; sending another message continues the chat. A sleeping box is just a folder and costs nothing.
- **Delete** stops the box and deletes everything in it, then removes the chat.
- **Publish** commits Claude's work on a new `workshop/…` branch, pushes it from a clean copy Workshop makes itself (so nothing Claude wrote into `.git/config` ever runs with the token), and opens a pull request against the repository's default branch (the branch is `workshop/<first 8 characters of the chat id>`). The title defaults to the chat's title (≤ 200 characters), the body to empty (≤ 20,000). Answers with the pull request's `url`. Why a pull request: nothing reaches your main branch until you merge it on GitHub.

## The live chat stream

### GET `/api/chats/:id/events?from=<n>`
- **Auth:** signed in. **Answer:** `text/event-stream`, kept alive with comments.
- **Events:**
  - `event: ev` with `id: <n>` and data `{ n, t, kind, … }`, one per entry of the chat's log, in order. `kind` is `user` (`{ text }`), `status` (`{ state, message }` with `state` one of `queued`, `starting`, `cloning`, `working`, `idle`, `asleep`, `error`), `claude` (`{ msg }`, one message from Claude Code's stream-JSON output: text, tool calls and their results), or `publish` (`{ url, branch }`).
  - `event: ready` with `{ ready: true, awake }` once the stored history has been sent; everything after it is live.
  - `event: problem` with an error sentence.
- **How:** every event is numbered and appended to the box's `events.jsonl` before it is broadcast. A watcher subscribes to the live feed *first*, then replays the file from `from`, so nothing can fall in between, then forwards live events with a higher number. After a dropped connection the browser sends `Last-Event-ID` and the stream resumes from the next number (the larger of that and `?from=`). A watcher that falls too far behind is disconnected and simply reconnects from its last number.
- **Why:** the page shows every file Claude reads, every edit and command as it happens, survives reloads and flaky phone connections without losing or repeating anything, and costs nothing while nobody is watching.

## The engine behind the API

The routes are a thin layer: they validate, store the chat list and settings, and pass one of the requests in `src/proto.rs` to the engine (`src/engine/`, or `src/mock.rs` in preview mode):

| Request | Sent by | What the engine does |
| --- | --- | --- |
| `status` | `GET /api/status`, `PUT /api/limits` | Reports accounts, ceilings, awake boxes, the sandbox self-test and Claude Code's version |
| `set_secret` / `clear_secret` | `/api/accounts/:kind` | Checks and stores, or forgets, a token |
| `repos` | `GET /api/repos` | Lists the GitHub repositories |
| `send` | `POST …/messages` | Starts or wakes the box (`src/sandbox.rs`: user namespaces + Landlock, network only through the filtering proxy in `src/engine/proxy.rs`) and hands the message to Claude Code |
| `stop` | `POST …/stop` | Ends the turn, puts the box to sleep |
| `delete` | `DELETE /api/chats/:id` | Stops the box and deletes its folder |
| `publish` | `POST …/publish` | Branch, push from a clean copy, open the pull request |

The engine checks every request again (`valid_chat_id`, `valid_repo`, message size, `Engine::clamp` for limits): a box or a request never chooses paths, programs, mounts or git URLs. How boxes are built and what they can't do is in [ARCHITECTURE.md](ARCHITECTURE.md) and [SECURITY.md](SECURITY.md).
