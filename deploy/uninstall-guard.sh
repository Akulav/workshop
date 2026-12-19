#!/usr/bin/env bash
# Remove the Workshop guard. Boxes and their files stay unless you add --purge.
#
#   sudo bash deploy/uninstall-guard.sh           # keep boxes, accounts and settings
#   sudo bash deploy/uninstall-guard.sh --purge   # delete everything the guard kept
#
# Made with ♥ by Akulav

set -euo pipefail
[ "$(id -u)" = 0 ] || { echo "Run this with root: sudo bash $0" >&2; exit 1; }

PURGE=0
[ "${1:-}" = "--purge" ] && PURGE=1

systemctl disable --now workshop-guard.socket workshop-guard.service 2>/dev/null || true
systemctl disable --now workshop-guard-firewall.service 2>/dev/null || true
pkill -u workshop 2>/dev/null || true
rm -f /etc/systemd/system/workshop-guard.socket \
      /etc/systemd/system/workshop-guard.service \
      /etc/systemd/system/workshop-guard-firewall.service
systemctl daemon-reload
nft delete table inet workshop_guard 2>/dev/null || true
rm -rf /usr/local/lib/workshop /etc/workshop-guard-client

if [ "$PURGE" = 1 ]; then
  if [ -d /var/lib/workshop-guard ]; then
    # Box files belong to the boxes' sub-ids; remove them from that namespace first.
    ( cd /var/lib/workshop-guard && runuser -u workshop -- env HOME=/var/lib/workshop-guard podman unshare rm -rf /var/lib/workshop-guard/boxes ) 2>/dev/null || true
    rm -rf /var/lib/workshop-guard
  fi
  rm -rf /etc/workshop-guard
  sed -i '/^workshop:/d' /etc/subuid /etc/subgid 2>/dev/null || true
  userdel workshop 2>/dev/null || true
  groupdel workshop-clients 2>/dev/null || true
  echo "The guard and everything it kept are gone. The Workshop website's own data (DATA_DIR) is untouched."
else
  echo "The guard is removed. Boxes, accounts and settings are kept in /var/lib/workshop-guard and /etc/workshop-guard."
  echo "Run with --purge to delete them too."
fi
