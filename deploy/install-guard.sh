#!/usr/bin/env bash
# Install or update the Workshop guard: the service that makes the sealed
# boxes Claude works in. Run it once with root, from the Workshop folder that
# AutoNode built (it uses target/release/workshop-guard), and again after
# updates that change the guard.
#
#   sudo bash deploy/install-guard.sh
#
# Settings (environment variables, all optional):
#   WORKSHOP_TOTAL_MEM      Most memory all boxes together may use. Default 6G.
#   WORKSHOP_BOX_MEM_MB     Highest memory per box the app may choose. Default 4096.
#   WORKSHOP_BOX_CPUS       Highest processor threads per box. Default: threads - 1.
#   WORKSHOP_BOX_DISK_MB    Highest disk per box. Default 20480.
#   WORKSHOP_MAX_PARALLEL   Most boxes at the same time. Default 2.
#   WORKSHOP_APP_USER       The user the Workshop website runs as. Default autonode.
#   WORKSHOP_SKIP_IMAGE=1   Don't rebuild the box image.
#
# Made with ♥ by Akulav

set -euo pipefail

say()  { printf '\033[1m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[33mWarning:\033[0m %s\n' "$*" >&2; }
die()  { printf '\033[31mError:\033[0m %s\n' "$*" >&2; exit 1; }

[ "$(id -u)" = 0 ] || die "Run this with root: sudo bash $0"
[ "$(uname -s)" = Linux ] || die "The guard only runs on Linux."
command -v systemctl >/dev/null || die "The guard needs systemd."

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/.." && pwd)"
BIN_SRC="$REPO/target/release/workshop-guard"
[ -x "$BIN_SRC" ] || die "$BIN_SRC doesn't exist yet. Deploy Workshop in AutoNode first (it builds both programs), then run this again."

GUARD_USER=workshop
CLIENT_GROUP=workshop-clients
APP_USER="${WORKSHOP_APP_USER:-autonode}"
ETC=/etc/workshop-guard
DATA=/var/lib/workshop-guard
LIBDIR=/usr/local/lib/workshop
TOTAL_MEM="${WORKSHOP_TOTAL_MEM:-6G}"
THREADS="$(nproc)"
DEF_CPUS=$(( THREADS > 1 ? THREADS - 1 : 1 ))
BOX_MEM="${WORKSHOP_BOX_MEM_MB:-4096}"
BOX_CPUS="${WORKSHOP_BOX_CPUS:-$DEF_CPUS}"
BOX_DISK="${WORKSHOP_BOX_DISK_MB:-20480}"
MAX_PAR="${WORKSHOP_MAX_PARALLEL:-2}"

for v in BOX_MEM BOX_DISK MAX_PAR; do
  [[ "${!v}" =~ ^[0-9]+$ ]] || die "$v must be a whole number."
done
[[ "$BOX_CPUS" =~ ^[0-9]+(\.[0-9]+)?$ ]] || die "WORKSHOP_BOX_CPUS must be a number."
[[ "$TOTAL_MEM" =~ ^[0-9]+[KMG]?$ ]] || die "WORKSHOP_TOTAL_MEM must look like 6G or 6144M."

# Boxes get their own network through pasta, which needs /dev/net/tun.
# Proxmox doesn't give it to LXC containers unless asked.
if [ ! -c /dev/net/tun ]; then
  CTID=$(hostname | sed -n 's/^CT\([0-9]\+\)$/\1/p')
  die "This container has no /dev/net/tun, which boxes need for their own network.
On the Proxmox host (not in here), add these two lines to /etc/pve/lxc/${CTID:-<id>}.conf:

    lxc.cgroup2.devices.allow: c 10:200 rwm
    lxc.mount.entry: /dev/net/tun dev/net/tun none bind,create=file

then restart the container (pct reboot ${CTID:-<id>}) and run this again."
fi

# ---------- packages ----------

say "Installing podman, pasta, nftables, git and curl"
if command -v apt-get >/dev/null; then
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq
  apt-get install -y -qq podman passt uidmap fuse-overlayfs nftables git curl ca-certificates >/dev/null
elif command -v dnf >/dev/null; then
  dnf install -y -q podman passt shadow-utils fuse-overlayfs nftables git curl
elif command -v pacman >/dev/null; then
  pacman -Sy --noconfirm --needed podman passt fuse-overlayfs nftables git curl
elif command -v zypper >/dev/null; then
  zypper -n -q install podman passt fuse-overlayfs nftables git curl
else
  die "Couldn't find a package manager. Install podman, passt, nftables, git and curl yourself, then run this again."
fi
command -v podman >/dev/null || die "podman didn't install."
command -v nft >/dev/null || die "nftables didn't install."

# ---------- users ----------

say "Creating the $GUARD_USER user and the $CLIENT_GROUP group"
getent group "$CLIENT_GROUP" >/dev/null || groupadd --system "$CLIENT_GROUP"
if ! id "$GUARD_USER" >/dev/null 2>&1; then
  useradd --system --home-dir "$DATA" --no-create-home --shell /usr/sbin/nologin "$GUARD_USER"
fi
if id "$APP_USER" >/dev/null 2>&1; then
  usermod -aG "$CLIENT_GROUP" "$APP_USER"
else
  warn "There's no user called $APP_USER. Add the user Workshop runs as to the $CLIENT_GROUP group yourself."
fi

# Sub-ids for the boxes' users. Inside an unprivileged LXC container only ids
# below 65536 exist, so the range must fit there.
if ! grep -q "^$GUARD_USER:" /etc/subuid 2>/dev/null || ! grep -q "^$GUARD_USER:" /etc/subgid 2>/dev/null; then
  MAPPED=$(awk '{ s += $3 } END { print s }' /proc/self/uid_map)
  if [ "${MAPPED:-0}" -le 65536 ]; then START=40000; COUNT=24000; else START=200000; COUNT=65536; fi
  END=$((START + COUNT - 1))
  if awk -F: -v a="$START" -v b="$END" '$3 >= a && $3 <= b { found = 1 } END { exit !found }' /etc/passwd; then
    die "A user already has an id between $START and $END. Free that range or add a sub-id range for $GUARD_USER to /etc/subuid and /etc/subgid yourself."
  fi
  for f in /etc/subuid /etc/subgid; do
    touch "$f"
    if awk -F: -v a="$START" -v b="$END" '{ s = $2; e = $2 + $3 - 1 } s <= b && e >= a { bad = 1 } END { exit !bad }' "$f"; then
      die "The ids $START-$END are already given to another user in $f. Add a free range for $GUARD_USER yourself."
    fi
    grep -q "^$GUARD_USER:" "$f" || echo "$GUARD_USER:$START:$COUNT" >> "$f"
  done
fi

# ---------- files ----------

say "Writing settings to $ETC"
install -d -m 0750 -o root -g "$GUARD_USER" "$ETC"
install -d -m 0700 -o "$GUARD_USER" -g "$GUARD_USER" "$DATA"
install -d -m 0755 -o root -g root "$LIBDIR"

if [ ! -s "$ETC/token" ]; then
  head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$ETC/token"
fi
chown root:"$GUARD_USER" "$ETC/token"; chmod 0640 "$ETC/token"
# The app's copy, readable by the app's group only. /etc/workshop-guard itself
# is closed to that group, so the copy sits next to it.
install -m 0640 -o root -g "$CLIENT_GROUP" "$ETC/token" /etc/workshop-guard.client.token.tmp
mkdir -p /etc/workshop-guard-client
chmod 0750 /etc/workshop-guard-client; chown root:"$CLIENT_GROUP" /etc/workshop-guard-client
mv /etc/workshop-guard.client.token.tmp /etc/workshop-guard-client/token

cat > "$ETC/config.json" <<EOF
{
  "token_file": "$ETC/token",
  "data_dir": "$DATA",
  "socket": "/run/workshop-guard/guard.sock",
  "image": "localhost/workshop-box:latest",
  "ceiling": { "mem_mb": $BOX_MEM, "cpus": $BOX_CPUS, "disk_mb": $BOX_DISK, "max_parallel": $MAX_PAR, "idle_minutes": 120 },
  "podman_args": ["--network=pasta:--no-map-gw", "--dns=1.1.1.1", "--dns=9.9.9.9"],
  "exit_after_idle_secs": 600
}
EOF
chown root:"$GUARD_USER" "$ETC/config.json"; chmod 0640 "$ETC/config.json"

# Rootless podman settings for the guard's user: no kernel keyring (off in
# many LXC containers), cgroups handled inside the guard's own cgroup.
install -d -m 0700 -o "$GUARD_USER" -g "$GUARD_USER" "$DATA/.config" "$DATA/.config/containers"
cat > "$DATA/.config/containers/containers.conf" <<'EOF'
[containers]
keyring = false
log_driver = "k8s-file"

[engine]
cgroup_manager = "cgroupfs"
events_logger = "file"
EOF
chown "$GUARD_USER:$GUARD_USER" "$DATA/.config/containers/containers.conf"

install -m 0755 -o root -g root "$BIN_SRC" "$LIBDIR/workshop-guard.new"
mv "$LIBDIR/workshop-guard.new" "$LIBDIR/workshop-guard"

# ---------- firewall ----------

say "Closing the boxes off from this server, its websites and your home network"
cat > "$ETC/firewall.nft" <<EOF
# Everything the guard's user sends (the guard, and every box through pasta)
# may go to the internet only: not to this machine and not to private networks.
table inet workshop_guard
delete table inet workshop_guard
table inet workshop_guard {
  chain out {
    type filter hook output priority 0; policy accept;
    meta skuid != "$GUARD_USER" accept
    ct state established,related accept
    fib daddr type local reject
    ip daddr { 0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, 169.254.0.0/16, 172.16.0.0/12, 192.0.0.0/24, 192.168.0.0/16, 198.18.0.0/15, 224.0.0.0/3 } reject
    ip6 daddr { ::1/128, ::ffff:0:0/96, 64:ff9b::/96, fc00::/7, fe80::/10, ff00::/8 } reject
  }
}
EOF
chmod 0644 "$ETC/firewall.nft"
nft -c -f "$ETC/firewall.nft" || die "nftables refused the firewall rules (see above)."

cat > /etc/systemd/system/workshop-guard-firewall.service <<EOF
[Unit]
Description=Workshop guard firewall (boxes reach the internet only)
Before=workshop-guard.service network-pre.target
Wants=network-pre.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=$(command -v nft) -f $ETC/firewall.nft
ExecStop=$(command -v nft) delete table inet workshop_guard

[Install]
WantedBy=multi-user.target
EOF

# ---------- services ----------

say "Writing the systemd units"
IO_WEIGHT=""
grep -qw io /sys/fs/cgroup/cgroup.controllers 2>/dev/null && IO_WEIGHT="IOWeight=1"

cat > /etc/systemd/system/workshop-guard.socket <<EOF
[Unit]
Description=Workshop guard socket (starts the guard on demand)

[Socket]
ListenStream=/run/workshop-guard/guard.sock
SocketUser=root
SocketGroup=$CLIENT_GROUP
SocketMode=0660
DirectoryMode=0755

[Install]
WantedBy=sockets.target
EOF

cat > /etc/systemd/system/workshop-guard.service <<EOF
[Unit]
Description=Workshop guard (sealed boxes for Claude)
Requires=workshop-guard.socket workshop-guard-firewall.service
After=workshop-guard.socket workshop-guard-firewall.service network-online.target

[Service]
Type=simple
User=$GUARD_USER
Group=$GUARD_USER
ExecStart=$LIBDIR/workshop-guard serve
Environment=HOME=$DATA
Environment=XDG_RUNTIME_DIR=/run/workshop-guard-run
Environment=WORKSHOP_GUARD_CONFIG=$ETC/config.json
RuntimeDirectory=workshop-guard-run
RuntimeDirectoryMode=0700
# Exits by itself when idle; the socket starts it again.
Restart=on-failure
RestartSec=5
KillMode=mixed
TimeoutStopSec=30

# Totals for the guard and every box together. Websites always come first.
Delegate=yes
MemoryMax=$TOTAL_MEM
MemorySwapMax=0
CPUWeight=1
$IO_WEIGHT
TasksMax=4096

# What the guard and its boxes can't see at all.
InaccessiblePaths=-/var/lib/autonode -/etc/autonode -/opt/autonode -/root -/etc/workshop-guard-client
ProtectHome=yes
ProtectSystem=full
PrivateTmp=yes
ProtectProc=invisible
ProtectKernelModules=yes
ProtectClock=yes
RestrictRealtime=yes
LockPersonality=yes

[Install]
Also=workshop-guard.socket
EOF

systemctl daemon-reload
systemctl stop workshop-guard.service 2>/dev/null || true
systemctl enable --now workshop-guard-firewall.service >/dev/null
systemctl restart workshop-guard-firewall.service

# ---------- the box image ----------

as_guard() {
  # Same environment the service gives podman, without the service's sandbox.
  install -d -m 0700 -o "$GUARD_USER" -g "$GUARD_USER" /run/workshop-guard-build
  ( cd "$DATA" && runuser -u "$GUARD_USER" -- env HOME="$DATA" XDG_RUNTIME_DIR=/run/workshop-guard-build "$@" )
}
stop_guard_processes() {
  # Rootless podman keeps a small "pause" process; it must be started from
  # inside the guard's sandbox, not from this script.
  pkill -u "$GUARD_USER" 2>/dev/null || true
  sleep 1
  pkill -9 -u "$GUARD_USER" 2>/dev/null || true
  rm -rf /run/workshop-guard-build
}

if [ "${WORKSHOP_SKIP_IMAGE:-0}" != 1 ]; then
  say "Building the box image (a few minutes the first time)"
  BUILD_CTX="$DATA/image"
  install -d -m 0700 -o "$GUARD_USER" -g "$GUARD_USER" "$BUILD_CTX"
  install -m 0644 -o "$GUARD_USER" -g "$GUARD_USER" "$HERE/Containerfile" "$BUILD_CTX/Containerfile"
  as_guard podman build --quiet --pull=newer -t workshop-box:latest "$BUILD_CTX" >/dev/null \
    || die "Building the box image failed (see above)."
  as_guard podman image prune -f >/dev/null 2>&1 || true
fi

# ---------- self-test ----------

say "Checking that a box reaches the internet but nothing on this server or your network"
GW=$(ip -4 route show default 2>/dev/null | awk '{ print $3; exit }')
SELF=$(hostname -I 2>/dev/null | awk '{ print $1 }')
probe() {
  as_guard podman run --rm --network=pasta:--no-map-gw --dns=1.1.1.1 --entrypoint curl \
    localhost/workshop-box:latest -s -o /dev/null -m 6 -w '%{http_code}' "$1" 2>/dev/null || true
}
FAILED=0
code=$(probe https://api.github.com)
if [ -n "$code" ] && [ "$code" != 000 ]; then echo "  ✓ github.com reachable"; else warn "A box couldn't reach github.com. Check the server's internet and DNS."; fi
for target in "http://127.0.0.1:7070" ${SELF:+"http://$SELF:7070"} ${SELF:+"http://$SELF:80"} ${GW:+"http://$GW"}; do
  code=$(probe "$target")
  if [ -z "$code" ] || [ "$code" = 000 ]; then
    echo "  ✓ $target blocked"
  else
    echo "  ✗ $target answered ($code)"
    FAILED=1
  fi
done
stop_guard_processes
[ "$FAILED" = 0 ] || die "A box could reach something on this server or your network. The guard was not started. Check 'nft list table inet workshop_guard'."

systemctl enable --now workshop-guard.socket >/dev/null
systemctl restart workshop-guard.socket

# ---------- the app's data folder ----------

APP_DATA=/var/lib/workshop-app
if id "$APP_USER" >/dev/null 2>&1 && [ ! -d "$APP_DATA" ]; then
  install -d -m 0700 -o "$APP_USER" -g "$APP_USER" "$APP_DATA"
fi

cat <<EOF

$(printf '\033[1;32mThe guard is installed.\033[0m')

Next, in AutoNode, open the Workshop website's settings:
  1. Environment: add   DATA_DIR=$APP_DATA
  2. Restart the website (it picks up the $CLIENT_GROUP group then).
  3. Open Workshop. The setup code is in the website's log.

Limits: boxes together use at most $TOTAL_MEM of memory and get processor time
only when your websites don't need it. Each box: up to ${BOX_MEM} MB, $BOX_CPUS threads,
$((BOX_DISK / 1024)) GB of disk, $MAX_PAR at a time. Run this again with other
WORKSHOP_* values to change these ceilings.

Made with ♥ by Akulav
EOF
