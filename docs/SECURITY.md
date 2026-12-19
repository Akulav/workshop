# Security

Workshop lets an AI run any command it likes inside a box on your server. The design assumes that whatever runs in a box may be hostile, and asks one question: what can it reach?

## What a box can reach

| Thing | Reachable? | Why not |
| --- | --- | --- |
| The internet (GitHub, npm, crates.io, Anthropic) | Yes | Claude needs it |
| Your websites on `127.0.0.1:3001…` | No | Firewall: the guard's user may not send to any address of this machine |
| AutoNode's dashboard (`:7070`) and proxy via this machine's addresses | No | Same rule |
| Your home network, router, other Proxmox guests | No | Firewall: private, link-local, CGNAT and multicast ranges are rejected for the guard's user |
| Website files, AutoNode's settings and keys | No | Not mounted into boxes; hidden from the guard itself (`InaccessiblePaths`) |
| Other users' processes | No | `ProtectProc=invisible` and the box's own PID namespace |
| Other chats' boxes | No | Each box mounts only its own folder |
| Your GitHub token | No | Only the guard uses it, outside the boxes |
| Your Claude token | **Yes** | Claude Code needs it to run. Treat it as known to whatever runs in the box; revoke it at claude.ai if in doubt |

The firewall works on the **sending user** (`meta skuid workshop`), so it covers the guard itself and every box, because all box traffic leaves through pasta, which runs as that user. It lives in its own nftables table, `inet workshop_guard`, loaded by `workshop-guard-firewall.service` before the guard can start. The installer starts a box and checks that the dashboard, this machine's address and the router are unreachable, and refuses to finish otherwise.

## Layers

1. **Proxmox:** the LXC container must be unprivileged, so root inside it is a nobody on the host.
2. **systemd:** the guard runs as `workshop`, not root, with a memory total, the lowest CPU and IO weight, and a sandbox that hides AutoNode's folders, `/root`, `/home` and other processes.
3. **Podman (rootless):** boxes get their own user, mount, PID, network and UTS namespaces. Inside, Claude is uid 1000, mapped to an unused sub-id. All capabilities are dropped, `no-new-privileges` is set, and the root filesystem is read-only.
4. **The firewall** above.
5. **The app** is a separate, unprivileged website that can only send the guard a fixed set of requests, with every argument validated by the guard again (chat ids, repository names, limits clamped to the installer's ceilings).

## The app

- Password: Argon2id; 10 characters or more. First setup needs the setup code from the website's log, so nobody who finds the page first can claim it.
- Sessions: HMAC-SHA256-signed cookies, `HttpOnly`, `SameSite=Strict`, `Secure` behind HTTPS, 30 days. Changing the password or "Sign out everywhere" rotates the signing key.
- Wrong passwords: 5 → 1 minute pause, 10 → 15 minutes, 20+ → 1 hour, per address (taken from AutoNode's `X-Forwarded-For` only when the request comes from the local proxy).
- Changes need the `X-Workshop: 1` header and a matching `Origin`, which a page on another site can't send.
- Strict Content-Security-Policy (no inline scripts or styles, nothing from other servers), `X-Frame-Options: DENY`, no referrer. The interface builds the page from text nodes and never puts chat content through `innerHTML`; links from Claude open only `http(s)` addresses, in a new tab without an opener.

## Publishing

The guard never runs git with the token inside a repository the box controls. It fetches the box's commits into a fresh bare repository of its own and pushes from there, with no system or user git config, hooks off, and only `https` allowed. It also refuses a `.git` that is a link or a `gitdir:` file.

## Known limits

- **The guard socket trusts the `autonode` user.** All AutoNode websites run as that one user, and the guard token is readable by the `workshop-clients` group, which that user is in. A compromised website could therefore ask the guard to start boxes, read chat events or publish a box's branch. It still can't reach the GitHub token, other servers' files, or anything a box can't. Hosting Workshop in its own LXC container removes this.
- **The Claude token is visible inside boxes**, as above.
- **Disk limits are checked every minute**, not enforced by the filesystem, so a box can briefly go over its limit before it is stopped.
- **A kernel bug** could let a box escape its namespaces. It would land as an unused sub-id inside an unprivileged LXC container, behind the firewall above. MicroVMs would close this but need KVM and more memory.
- **What Claude pushes is code you haven't read.** It only reaches a `workshop/…` branch and a pull request; review it before merging, especially changes to CI workflows.

## Reporting

Please report security problems privately to the author through GitHub rather than in a public issue.
