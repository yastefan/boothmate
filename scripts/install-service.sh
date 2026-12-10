#!/bin/sh
# Starts Boothmate at boot as a systemd service (Linux, e.g. a Raspberry Pi), headless:
# open the web UI from another device. Run it from the Boothmate folder:
#   ./install-service.sh            install and start
#   ./install-service.sh remove     stop and remove
# The service runs as the user who calls the script (through sudo), with this folder as data folder.
set -eu
unit=/etc/systemd/system/boothmate.service
dir=$(cd "$(dirname "$0")" && pwd)
user=${SUDO_USER:-$(id -un)}
sudo=""
[ "$(id -u)" -eq 0 ] || sudo=sudo

if [ "${1:-}" = remove ]; then
  $sudo systemctl disable --now boothmate.service 2>/dev/null || true
  $sudo rm -f "$unit"
  $sudo systemctl daemon-reload
  echo "Boothmate service removed."
  exit 0
fi

[ -x "$dir/boothmate" ] || { echo "No boothmate binary in $dir" >&2; exit 1; }
# MIDI controllers (ALSA) need the audio group.
id -nG "$user" | grep -qw audio || $sudo usermod -aG audio "$user"

$sudo tee "$unit" >/dev/null <<UNIT
[Unit]
Description=Boothmate (grandMA3 companion)
Wants=network-online.target
After=network-online.target sound.target

[Service]
User=$user
SupplementaryGroups=audio
ExecStart="$dir/boothmate" --dir "$dir" --no-window
Restart=on-failure
RestartSec=2

[Install]
WantedBy=multi-user.target
UNIT
$sudo systemctl daemon-reload
$sudo systemctl enable --now boothmate.service
echo "Boothmate runs as a service now (log: journalctl -u boothmate -f, or logs/ in $dir)."
