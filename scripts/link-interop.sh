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
LINK_PROBE="$work/probe" cargo test --locked link::tests::interop -- --ignored --nocapture --test-threads=1
