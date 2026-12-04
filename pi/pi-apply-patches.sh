#!/bin/sh
# pi-apply-patches.sh — pi update self 后一键复位"服役四件套" + 结构自验
#
# 背景：pi update self 会整体重写 bundle/chunks（文件名 hash 都会变），
# 四个部件需重新落到新 bundle 上。本脚本按顺序复位并自验，幂等——
# 没升级时重跑只会打印 "already patched"。
#
# 四件套（缺一不可，详见 README.md 与案例文档）：
#   1. launcher（/var/mobile/.local/bin/pi）→ pi-entry.mjs 入口
#      （fetch-shim v2 先行装载 + HERDR_AGENT=pi 注入）。
#      pi update self 不动 launcher，这里是Safety net。
#   2. patch-undici-noop.sh —— noop configureHttpDispatcher()，
#      否则 undici.install() 覆盖 shim，completion 走原味 undici fetch，
#      body 流在 lexe 上静默 hang（2026-12-04 实证 TUI 空转 128s）。
#   3. patch-keepalive.sh —— EnvHttpProxyAgent keepAliveTimeout 600s。
#   4. patch-abort-name.sh —— InformationalError("aborted") →
#      RequestAbortedError，防 attach 竞态期糊屏。
#
# 用法：
#   pi-apply-patches.sh              # 复位 + 结构自验（不耗上游配额）
#   pi-apply-patches.sh --smoke      # 追加一次真实 -p 冒烟（真调上游）
#   pi-apply-patches.sh <bundle-dir> # bundle 路径非常规时
set -u

BUNDLE="/var/mobile/pi-test/node_modules/@earendil-works/pi-coding-agent/dist/bundle"
SMOKE=0
for a in "$@"; do
  [ "$a" = "--smoke" ] && SMOKE=1 || BUNDLE="$a"
done

LAUNCHER="/var/mobile/.local/bin/pi"
PATCHDIR="/var/mobile/.pi/agent"
PI="/var/mobile/.local/bin/pi"

echo "==> [1/4] launcher 检查"
if [ ! -f "$LAUNCHER" ] || ! grep -q "pi-entry.mjs" "$LAUNCHER" || ! grep -q "HERDR_AGENT=pi" "$LAUNCHER"; then
  cat > "$LAUNCHER" <<'EOF'
#!/bin/sh
# pi — earendil-works AI coding agent on lexe (armv7s)
# HERDR_AGENT 注入：herdr agent 面板 iOS 身份识别主通道（env 段完整可读）
# pi-entry.mjs：装 fetch-shim v2（dispatch-handler，流式稳定+正确 AbortError 语义）
# 配套：chunk patch-undici-noop（noop configureHttpDispatcher，否则
# undici.install() 覆盖本 shim，completion 走原味 undici fetch → body 流在
# lexe 上静默 hang，2026-12-04 实证 TUI 空转 128s）。
HERDR_AGENT=pi
export HERDR_AGENT
exec /var/mobile/.local/bin/lexe /var/mobile/.pi/agent/pi-entry.mjs "$@"
EOF
  chmod 755 "$LAUNCHER" && chown mobile:mobile "$LAUNCHER"
  echo "    launcher 已复位（pi-entry.mjs 入口 + HERDR_AGENT）"
else
  echo "    launcher OK（已是 entry 入口）"
fi

echo "==> [2/4] chunk 补丁复位（noop → keepalive → abortname）"
sh "$PATCHDIR/patch-undici-noop.sh" "$BUNDLE" || { echo "[x] noop 补丁失败"; exit 1; }
sh "$PATCHDIR/patch-keepalive.sh"      || { echo "[x] keepalive 补丁失败"; exit 1; }
sh "$PATCHDIR/patch-abort-name.sh"     || { echo "[x] abortname 补丁失败"; exit 1; }

echo "==> [3/4] 结构自验"
CHUNK=$(grep -l "){return;let normalizedTimeoutMs=parseHttpIdleTimeoutMs" "$BUNDLE"/chunks/chunk-*.js 2>/dev/null | head -n 1)
[ -n "$CHUNK" ] || { echo "[x] noop 标记未命中（升级后函数签名变了?）"; exit 1; }
grep -qF "keepAliveTimeout:6e5,keepAliveMaxTimeout:6e5" "$CHUNK" || { echo "[x] keepalive 标记未命中"; exit 1; }
grep -qF 'util.destroy(socket,new RequestAbortedError("The operation was aborted"))' "$CHUNK" || { echo "[x] abortname 标记未命中"; exit 1; }
echo "    三标记齐（$(basename "$CHUNK")）"
"$PI" --version >/dev/null 2>&1 || { echo "[x] pi --version 失败（bundle 语法坏? 检查 .bak 回滚）"; exit 1; }
echo "    pi --version OK（$("$PI" --version 2>&1)）"

if [ "$SMOKE" = "1" ]; then
  echo "==> [4/4] 真实冒烟（--smoke：真调上游，耗时计费）"
  timeout 120 "$PI" -p "只回复两个字母: ok" --provider oc-free \
    --model deepseek-v4.1-flash-free --mode json 2>&1 \
    | grep -q '"stopReason":"stop"' \
    && echo "    冒烟通过（stopReason=stop，流式完整返回）" \
    || { echo "[x] 冒烟失败（看 fetch-shim.log 与 relay requests.log）"; exit 1; }
else
  echo "==> [4/4] 跳过真实冒烟（加 --smoke 开启真调上游）。目验替代：herdr 重进 pane 发一句话看出字"
fi
echo "==> 全部完成"