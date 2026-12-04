#!/bin/sh
# patch-undici-noop.sh — neutralize pi's undici global-fetch install
# 2026-12-04 复活理由变更：不再是 no-WASM（wasmi 已恢复），而是——pi 的
# configureHttpDispatcher() 里 undici.install() 会把先于 bundle 装载的
# fetch-shim 覆盖掉，导致 completion 走原味 undici fetch：响应头 2s 到达、
# body 流在 lexe 上永不吐字（2026-12-04 实证：TUI 空转 128s 后用户中断，
# relay 侧 200 正常）。noop 后 SDK getDefaultFetch() 的裸 fetch 标识符
# 解析到 shim（设备探针已验证 globalThis.fetch 赋值对自由标识符可见），
# 流式经 dispatch-handler 稳如老狗。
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
