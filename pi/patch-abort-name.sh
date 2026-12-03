#!/bin/bash
# patch-abort-name.sh — 修 pi TUI 偶发 "InformationalError: aborted" 糊屏。
#
# 根因（2026-12-03 设备实证）：
#   undici client.js 的 abort handler：
#     util.errorRequest(client,request,err||new RequestAbortedError),
#     util.destroy(body),
#     util.destroy(socket,new InformationalError("aborted"))
#   前者 name="AbortError"（pi 认识，静默当中断处理）；但 destroy(socket,...)
#   把 InformationalError（name="InformationalError"）砸向 in-flight dispatch，
#   pi 的 TUI 错误渲染不认这个名字 → 直接糊屏 "InformationalError: aborted"。
#   触发形态：herdr GUI attach 与 pi 启动竞态——用户在 pi 就绪前按键
#   （Esc=interrupt / Ctrl-C），signal 早于 request.onRequestStart 触发，
#   走该分支。偶发、重进正常（relay 侧无请求记录=abort 在连接前）。
#
# 修法：同作用域（client.js 解构列表已验证含 RequestAbortedError）把
#   InformationalError("aborted") 换成 RequestAbortedError，错误名回归
#   AbortError 语义 → pi 识别为正常中断，静默收场。
# 与 patch-keepalive.sh 并列，pi update self 覆盖 chunk 后重跑即可。
set -eu
CHUNK="/var/mobile/pi-test/node_modules/@earendil-works/pi-coding-agent/dist/bundle/chunks/chunk-Q6QBNASS.js"
MARKER='util.destroy(socket,new RequestAbortedError("The operation was aborted"))'
OLD='util.destroy(socket,new InformationalError("aborted"))'

[ -f "$CHUNK" ] || { echo "[x] chunk 不存在: $CHUNK"; exit 1; }
if grep -qF "$MARKER" "$CHUNK"; then
    echo "[=] 已打过补丁，跳过"
    exit 0
fi
grep -qF "$OLD" "$CHUNK" || { echo "[x] 未找到注入点（pi 版本变了? 重新定位 client.js abort handler）"; exit 1; }
cp "$CHUNK" "$CHUNK.bak-abortname"
sed -i "s|$OLD|$MARKER|" "$CHUNK"
grep -qF "$MARKER" "$CHUNK" || { echo "[x] 注入失败，回滚"; cp "$CHUNK.bak-abortname" "$CHUNK"; exit 1; }
echo "[ok] abort 错误名已修正为 RequestAbortedError（备份: $CHUNK.bak-abortname）"
