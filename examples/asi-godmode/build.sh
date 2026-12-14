#!/bin/sh
# Build godmode.asi (Windows x64 PE DLL) with MinGW-w64 gcc.
# Requires: x86_64-w64-mingw32-gcc (Debian/Ubuntu: gcc-mingw-w64-x86-64).
set -eu
cd "$(dirname "$0")"
cc=${CC:-x86_64-w64-mingw32-gcc}
"$cc" -O2 -Wall -Wextra -shared -o godmode.asi godmode.c
echo "built godmode.asi"
pengvin="$(dirname "$0")/../../target/release/pengvin"
if [ -x "$pengvin" ]; then
  echo "self-check (census; TOTAL missing must be 0):"
  "$pengvin" census godmode.asi | grep -E 'TOTAL|missing' || true
else
  echo "self-check skipped: no built pengvin at $pengvin (build PengVIn first, then run: pengvin census godmode.asi)"
fi
