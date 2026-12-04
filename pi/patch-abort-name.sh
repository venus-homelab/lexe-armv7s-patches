#!/bin/sh
# patch-abort-name.sh — 修 pi TUI 偶发 "InformationalError: aborted" 糊屏（按内容标记定位）
#
# 根因（2026-12-03 设备实证）：undici client.js 的 abort handler：
#   util.errorRequest(client,request,err||new RequestAbortedError),
#   util.destroy(body),
#   util.destroy(socket,new InformationalError("aborted"))
# 前者 name="AbortError"（pi 认识，静默当中断处理）；但 destroy(socket,...)
# 把 InformationalError（name="InformationalError"）砸向 in-flight dispatch，
# pi 的 TUI 错误渲染不认这个名字 → 直接糊屏 "InformationalError: aborted"。
# 触发形态：herdr GUI attach 与 pi 启动竞态——用户在 pi 就绪前按键
# （Esc=interrupt / Ctrl-C），signal 早于 request.onRequestStart 触发，
# 走该分支。偶发、重进正常（relay 侧无请求记录=abort 在连接前）。
#
# 修法：同作用域（client.js 解构列表已验证含 RequestAbortedError）把
# InformationalError("aborted") 换成 RequestAbortedError，错误名回归
# AbortError 语义 → pi 识别为正常中断，静默收场。
# 与 patch-keepalive.sh 并列，pi update self 覆盖 bundle 后重跑即可
# （chunk 按内容定位，2026-12-04 起不再依赖文件名）。
set -eu

BUNDLE="${1:-/var/mobile/pi-test/node_modules/@earendil-works/pi-coding-agent/dist/bundle}"
OLD='util.destroy(socket,new InformationalError("aborted"))'
NEW='util.destroy(socket,new RequestAbortedError("The operation was aborted"))'

CHUNKS=$(grep -lF "$NEW" "$BUNDLE"/chunks/chunk-*.js 2>/dev/null || true)
if [ -n "$CHUNKS" ]; then
    echo "[=] 已打过补丁，跳过（$(echo "$CHUNKS" | grep -c . | tr -d ' ') 处）"
    exit 0
fi

CHUNKS=$(grep -lF "$OLD" "$BUNDLE"/chunks/chunk-*.js 2>/dev/null || true)
CNT=$(echo "$CHUNKS" | grep -c . || true)
[ "$CNT" = "1" ] || { echo "[x] 注入点不唯一（$CNT 个文件命中；pi 版本变了? 重新定位 client.js abort handler）"; exit 1; }

CHUNK="$CHUNKS"
cp "$CHUNK" "$CHUNK.bak-abortname"
sed -i "s|$OLD|$NEW|" "$CHUNK"
grep -qF "$NEW" "$CHUNK" || { echo "[x] 注入失败，回滚"; cp "$CHUNK.bak-abortname" "$CHUNK"; exit 1; }
echo "[ok] abort 错误名已修正为 RequestAbortedError（$(basename "$CHUNK")，备份: $(basename "$CHUNK").bak-abortname）"