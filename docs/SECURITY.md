# Security

Workshop lets an AI run any command it likes inside a box on your server. The design assumes that whatever runs in a box may be hostile, and asks one question: what can it reach?

## What a box can reach

| Thing | Reachable? | Why not |
| --- | --- | --- |
| The internet (GitHub, npm, crates.io, Anthropic) on ports 443 and 80 | Yes, through the proxy | Claude needs it |
| Your websites on `127.0.0.1:3001…`, AutoNode's dashboard | No | The box has its own network with nothing in it; the proxy refuses loopback addresses and `localhost` names |
| Your home network, router, other Proxmox guests | No | The proxy refuses private, link-local, CGNAT, multicast and reserved addresses, also inside IPv6 (mapped, NAT64, 6to4), and refuses a name if *any* of its addresses is one |
| Other ports and protocols (SSH, `git://`, raw DNS) | No | No network; the proxy only speaks HTTP `CONNECT` and plain HTTP to ports 443 and 80 |
| Website folders, `DATA_DIR`, AutoNode's settings, `/home`, `/root` | No | Not in the box's root folder |
| Other programs on the server (their memory, environment, open files, folders through `/proc`) | No | Own PID namespace; Landlock refuses ptrace-level access to anything outside the box |
| Other chats' boxes | No | Each box mounts only its own folder |
| Your GitHub token | No | Only the app uses it, outside the boxes |
| Your Claude token | **Yes** | Claude Code needs it to run. Treat it as known to whatever runs in the box; revoke it at claude.ai if in doubt |

## Layers

1. **Proxmox:** the LXC container should be unprivileged, so root inside it is a nobody on the host.
2. **AutoNode:** the site runs as an unprivileged user under systemd's sandbox (`NoNewPrivileges`, `ProtectSystem`, private `/tmp`…). With a memory limit set for the site, the app and all boxes together can't go over it.
3. **Namespaces:** each box has its own user, mount, PID, network, IPC and UTS namespaces. Inside, Claude is user 1000 with no capabilities in the outer world; `no_new_privs` is set, so setuid programs can't raise it.
4. **The box's root folder** is built from nothing, so only what Workshop puts there exists. System folders are read-only.
5. **Landlock** keeps the box out of every other program's `/proc` entries and, on newer kernels, its signals and abstract sockets.
6. **The proxy** is the only way out, as above.
7. **The app** checks every request (chat ids, repository names, limits clamped to the machine) and never gives the box a say in paths, programs or git URLs.

At start-up the app starts a test box, with an ordinary program of the same user running next to it, and checks from inside that `/work` is writable, `DATA_DIR` and `/etc/autonode` don't exist, and the neighbour's environment, root and working folder can't be opened. If any check fails, no box starts. `tests/sandbox.rs` checks more (users, hostname, read-only system, no direct network, the relay, no signals out, `no_new_privs`) with both kinds of `/proc`, on every push in CI.

## The app

- Password: Argon2id; 10 characters or more. First setup needs the setup code from the website's log, so nobody who finds the page first can claim it.
- Sessions: HMAC-SHA256-signed cookies, `HttpOnly`, `SameSite=Strict`, `Secure` behind HTTPS, 30 days. Changing the password or "Sign out everywhere" rotates the signing key.
- Wrong passwords: 5 → 1 minute pause, 10 → 15 minutes, 20+ → 1 hour, per address (taken from AutoNode's `X-Forwarded-For` only when the request comes from the local proxy).
- Changes need the `X-Workshop: 1` header and a matching `Origin`, which a page on another site can't send.
- Strict Content-Security-Policy (no inline scripts or styles, nothing from other servers), `X-Frame-Options: DENY`, no referrer. The interface builds the page from text nodes and never puts chat content through `innerHTML`; links from Claude open only `http(s)` addresses, in a new tab without an opener.
- The app makes itself non-dumpable at start-up, so even a program of the same user can't read its memory.

## Publishing

The app never runs git with the token inside a repository the box controls. It puts the box to sleep, fetches the box's commits into a fresh bare repository of its own without the token, and pushes from there, with no system or user git config, hooks off and only `https` allowed. It refuses a `.git` that is a link or a `gitdir:` file. Tokens reach git and curl through the environment or stdin, never the command line.

## Known limits

- **A box that broke out of everything above would be the website's user.** That needs a kernel bug. It could then read Workshop's `DATA_DIR`, tokens included. If AutoNode runs every site as the same user, it could also reach your other websites' files; give each site its own user in AutoNode to keep it inside Workshop.
- **The Claude token is visible inside boxes**, as above.
- **Memory and disk limits are checked, not enforced by the kernel.** A box can go over its share for up to 15 seconds (memory) or a minute (disk) before it is stopped. The site's memory limit in AutoNode is a hard cap for Workshop as a whole.
- **The server's `/proc` is usually shared with boxes.** They can see that other programs exist, with their names and command lines, but not look into them. Workshop puts no secrets on command lines.
- **What Claude pushes is code you haven't read.** It only reaches a `workshop/…` branch and a pull request; review it before merging, especially changes to CI workflows.

## Reporting

Please report security problems privately to the author through GitHub rather than in a public issue.
