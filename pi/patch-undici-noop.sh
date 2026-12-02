#!/bin/sh
# patch-undici-noop.sh — neutralize pi's undici global-fetch install (no-WASM hosts)
#
# Why: pi's bundle calls configureHttpDispatcher(), which unconditionally does
#   new undici.EnvHttpProxyAgent(...) + undici.setGlobalDispatcher(...) + undici.install()
# undici >= 7 parses HTTP/1 with llhttp compiled to WebAssembly (llhttp-wasm.js)
# and has NO JS fallback, so on runtimes without WebAssembly (our lexe armv7s
# port) every request dies with:
#   ERR_WEBASSEMBLY_NOT_SUPPORTED: WebAssembly is not supported in this
#   environment, but is required for HTTP/1 parsing
# After this patch configureHttpDispatcher() returns immediately, so
# globalThis.fetch stays whatever was installed before pi's bundle loads —
# on the iPad that is /var/mobile/.pi/agent/fetch-shim.mjs (node:http-based).
#
# Idempotent. `pi update self` rewrites the bundle — re-run this afterwards.
# Verified on pi 1.7.0 (chunk-Q6QBNASS.js); the chunk hash name may change on
# updates, so the marker is located by content, not filename.
#
# Usage: patch-undici-noop.sh [chunk-file-or-bundle-dir]
set -e

BUNDLE="${1:-/var/mobile/pi-test/node_modules/@earendil-works/pi-coding-agent/dist/bundle}"
MARKER="let normalizedTimeoutMs=parseHttpIdleTimeoutMs"
INS="return;"

if [ -d "$BUNDLE/chunks" ]; then
  CHUNK=$(grep -l "$MARKER" "$BUNDLE"/chunks/chunk-*.js 2>/dev/null | head -n 1)
elif [ -f "$BUNDLE" ]; then
  CHUNK=$BUNDLE
else
  echo "no pi bundle found under: $BUNDLE" >&2; exit 1
fi
[ -n "$CHUNK" ] || { echo "marker not found in $BUNDLE/chunks" >&2; exit 1; }

if grep -q "){$INS$MARKER" "$CHUNK"; then
  echo "already patched: $CHUNK"; exit 0
fi

CNT=$(grep -c "$MARKER" "$CHUNK")
[ "$CNT" = "1" ] || { echo "marker not unique ($CNT), refusing to patch" >&2; exit 1; }

N=$(grep -bo "$MARKER" "$CHUNK" | cut -d: -f1 | head -n 1)
ORIG=$(wc -c < "$CHUNK")
cp "$CHUNK" "$CHUNK.bak-undici"

head -c "$N" "$CHUNK" > /tmp/pi_patch_p1
tail -c +$((N + 1)) "$CHUNK" > /tmp/pi_patch_p2
printf '%s' "$INS" > /tmp/pi_patch_ins
cat /tmp/pi_patch_p1 /tmp/pi_patch_ins /tmp/pi_patch_p2 > /tmp/pi_patch_new

NEWSIZE=$(wc -c < /tmp/pi_patch_new)
[ "$NEWSIZE" -eq $((ORIG + ${#INS})) ] || { echo "size mismatch: $NEWSIZE != $((ORIG + ${#INS}))" >&2; exit 1; }
grep -q "){$INS$MARKER" /tmp/pi_patch_new || { echo "patched content verify failed" >&2; exit 1; }

mv /tmp/pi_patch_new "$CHUNK"
rm -f /tmp/pi_patch_p1 /tmp/pi_patch_p2 /tmp/pi_patch_ins
echo "patched: $CHUNK (backup: $CHUNK.bak-undici)"
