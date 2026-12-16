#!/bin/sh
# Ableton Link interop test: Boothmate's Link code against the official Ableton Link library.
# Builds a small reference peer (tools/link-probe/probe.cpp) and runs the ignored Rust test
# link::tests::interop, which starts it. Needs git, a C++17 compiler and UDP multicast on this machine.
# Linux and macOS.
set -eu
cd "$(dirname "$0")/.."
# Pinned to the newest stable Link release (LINK_REF=master tries the current beta).
LINK_REF="${LINK_REF:-Link-4.1.1}"
work="${TMPDIR:-/tmp}/boothmate-link-interop"
if [ ! -d "$work/link/.git" ]; then
  rm -rf "$work"
  mkdir -p "$work"
  git clone -q https://github.com/Ableton/link.git "$work/link"
fi
git -C "$work/link" fetch -q --tags origin
git -C "$work/link" checkout -q "$LINK_REF" 2>/dev/null || git -C "$work/link" checkout -q "origin/$LINK_REF"
git -C "$work/link" submodule update -q --init --depth 1 modules/asio-standalone
case "$(uname)" in
  Darwin) platform=-DLINK_PLATFORM_MACOSX=1 ;;
  *) platform=-DLINK_PLATFORM_LINUX=1 ;;
esac
c++ -O2 -std=c++17 -w $platform \
  -I"$work/link/include" -I"$work/link/modules/asio-standalone/asio/include" \
  tools/link-probe/probe.cpp -o "$work/probe" -lpthread
run() {
  LINK_PROBE="$work/probe" cargo test --locked link::tests::interop -- --ignored --nocapture --test-threads=1
}
echo "== IPv4 and IPv6"
run
# Link 3.1+ also talks over IPv6 link-local, as a fallback where IPv4 multicast does not get
# through (seen with Resolume on Windows over WiFi). Test that path alone where there is one.
if [ "$(uname)" = Darwin ] && ifconfig | grep -q 'inet6 fe80'; then has6=1
elif [ -r /proc/net/if_inet6 ] && grep -qv ' lo$' /proc/net/if_inet6 && grep -q '^fe80' /proc/net/if_inet6; then has6=1
else has6=0; fi
if [ "$has6" = 1 ]; then
  echo "== IPv6 link-local only"
  BOOTHMATE_LINK_IP=v6 run
else
  echo "== IPv6 link-local only: no IPv6 link-local address on this machine, not tested"
  [ -z "${LINK_REQUIRE_V6:-}" ] || exit 1
fi
