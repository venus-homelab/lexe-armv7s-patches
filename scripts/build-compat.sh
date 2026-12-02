#!/bin/bash
# build-compat.sh — (re)build scripts/libios-compat-armv7s.a
#
# The ios-armv7-builder compat archive is armv7 (ffmpeg/nginx era); linking
# it into an armv7s binary makes ld64 quarantine its symbols as `.island.N`
# (verified: `t _utimensat.island.4`), so dyld still fails with
# "Symbol not found: _utimensat". This script rebuilds the same stubs for
# armv7s from scripts/ios-compat-armv7s.c.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
w="$(mktemp -d)"; trap 'rm -rf "$w"' EXIT

export IOS_SYSROOT="${IOS_SYSROOT:-$HOME/ios-tool/iPhoneOS10.3.sdk}"
export IOS_LD64="${IOS_LD64:-$HOME/ios-tool/x-ld64/bin/x86_64-apple-darwin13.4.0-ld}"
export IOS_STUBDIR="${IOS_STUBDIR:-$HOME/ios-tool}"

"$here/ios-cc.sh" -O1 -fno-builtin -c "$here/ios-compat-armv7s.c" -o "$w/ios-compat.o"
"$here/ios-cc.sh" -O1 -fno-builtin -c \
  "$HOME/ios-armv7-builder/tools/sysroot/compat/atomic-compat.c" -o "$w/atomic-compat.o"
"$HOME/ios-armv7-builder/tools/darwin-ar" rcs "$here/libios-compat-armv7s.a" \
  "$w/ios-compat.o" "$w/atomic-compat.o"

# sanity: armv7s Mach-O with global-text stub symbols
file "$w/ios-compat.o" | grep -q armv7s || { echo "not armv7s" >&2; exit 1; }
llvm-nm "$here/libios-compat-armv7s.a" | grep -q "T _utimensat" || { echo "missing _utimensat" >&2; exit 1; }
echo "built $here/libios-compat-armv7s.a"