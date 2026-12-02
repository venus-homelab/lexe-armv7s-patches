#!/bin/bash
# apply-all.sh — replay every armv7s patch onto a fresh lexe checkout.
#
# Usage:
#   ./apply-all.sh /path/to/lexe-src
#
# Target must be a clean lexe checkout (git status empty) at the same
# upstream commit ef75394. Steps, in order:
#
#   1. lexe-src-changes.patch  — our edits to lexe's own files (Cargo
#      features, size_t fixes, fs stream skip, .cargo linker)
#   2. registry patches        — users-0.11.0 + ring-0.17.14 in
#      ~/.cargo/registry/src/<registry-hash>/ (USTC mirror copy)
#   3. vendor bindings         — rquickjs-sys armv7s-apple-ios.rs
#   4. scripts                 — ios-cc.sh, ios-link.sh, shims, compat
#
# Reverting: `git -C <lexe-src> checkout -- .` + reinstall the registry
# crates (cargo deletes nothing; simplest is `cargo clean -p users -p ring`
# after restoring .orig files from patches/registry/*/).
set -euo pipefail

LEXE_SRC="${1:?usage: apply-all.sh /path/to/lexe-src}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REG="$(echo ~/.cargo/registry/src/*/ | head -1)"   # USTC mirror dir

[ -d "$LEXE_Src/.git" ] || { [ -d "$LEXE_SRC/.git" ] || { echo "not a git checkout: $LEXE_SRC" >&2; exit 1; }; }

echo "== 1/4 lexe source changes"
cd "$LEXE_SRC"
git apply --check "$HERE/patches/lexe-src-changes.patch"
git apply "$HERE/patches/lexe-src-changes.patch"
mkdir -p .cargo
sed -i "s|/home/hesper/homelab/lexe-src|$LEXE_SRC|" .cargo/config.toml
echo "   applied (linker path rewritten to $LEXE_SRC)"

echo "== 2/4 registry patches"
cp "$HERE/patches/registry/users-0.11.0/base.rs" "$REG/users-0.11.0/src/base.rs"
cp "$HERE/patches/registry/ring-0.17.14/build.rs" "$REG/ring-0.17.14/build.rs"
cp "$HERE/patches/registry/ring-0.17.14/target.h" "$REG/ring-0.17.14/include/ring-core/target.h"
for f in "$HERE"/patches/registry/ring-0.17.14/pregenerated/*-ios32.S; do
  cp "$f" "$REG/ring-0.17.14/pregenerated/"
done
echo "   users-0.17.14 & ring-0.17.14 patched in $REG"

echo "== 3/4 rquickjs-sys bindings"
cp "$HERE/vendor/rquickjs-sys/src/bindings/armv7s-apple-ios.rs" \
   "$LEXE_SRC/vendor/rquickjs-sys/src/bindings/"
echo "   bindings installed"

echo "== 4/4 build scripts"
mkdir -p "$LEXE_SRC/scripts/shims"
cp "$HERE"/scripts/ios-cc.sh "$HERE"/scripts/ios-link.sh "$HERE"/scripts/build-compat.sh "$LEXE_SRC/scripts/"
cp "$HERE"/scripts/ios-compat-armv7s.c "$LEXE_SRC/scripts/"
cp "$HERE"/scripts/shims/ar "$HERE"/scripts/shims/ranlib "$LEXE_SRC/scripts/shims/"
chmod 755 "$LEXE_SRC/scripts/"*.sh "$LEXE_SRC/scripts/shims/"*
( cd "$LEXE_SRC/scripts" && ./build-compat.sh )
echo "   scripts + compat archive installed"

cat <<EOF

All patches applied. Build (host node build.mjs FIRST — see docs):

  cd $LEXE_SRC
  node build.mjs        # esbuild TS -> bundle/js/ (readline, stream, ...)
  cargo clean -p ring --target armv7s-apple-ios   # registry patch: force rebuild
  # then the standard build env; see README.md "Build recipe"

EOF