#!/bin/bash
# patch-keepalive.sh -- 消除 pi 在 lexe 上的 "InformationalError: socket idle timeout"。
#
# 根因（2026-12-03 设备实证）：
#   pi 的 configureHttpDispatcher()（chunk-Q6QBNASS.js）创建 EnvHttpProxyAgent
#   时只设 headersTimeout/bodyTimeout（默认 300s），未设 keepAliveTimeout →
#   undici 用默认 4s 自毁闲置连接并附带 InformationalError("socket idle
#   timeout")。pi 的 agent 工具循环（模型→bash→模型）秒级连发，反复踩
#   "销毁进行中 vs 新请求派发"的竞态窗口，错误漏到 TUI。
#   lexe 的 net 层已实测能 2ms 内浮出对端 FIN（end/close 事件精确），
#   因此回收交给服务端关闭即可，undici 不应自己带错误地销毁。
#
# 补丁：给 dispatcher 选项注入 keepAliveTimeout=600s（与 keepAliveMaxTimeout
# 同值）。会话期间连接常驻复用；服务端（bun relay，idleTimeout 10s→已另调
# 255s）的 FIN 成为唯一回收路径，全程无 InformationalError 产生源。
#
# 幂等：内容标记。pi update self 覆盖 chunk 后重跑本脚本即可。
set -eu
CHUNK="/var/mobile/pi-test/node_modules/@earendil-works/pi-coding-agent/dist/bundle/chunks/chunk-Q6QBNASS.js"
MARKER="keepAliveTimeout:6e5,keepAliveMaxTimeout:6e5"
OLD="allowH2:!1,proxyTunnel:!0,"

[ -f "$CHUNK" ] || { echo "[x] chunk 不存在: $CHUNK"; exit 1; }
if grep -qF "$MARKER" "$CHUNK"; then
    echo "[=] 已打过补丁，跳过"
    exit 0
fi
grep -qF "$OLD" "$CHUNK" || { echo "[x] 未找到注入点（pi 版本变了? 重新定位 configureHttpDispatcher）"; exit 1; }
cp "$CHUNK" "$CHUNK.bak-keepalive"
sed -i "s/$OLD/allowH2:!1,proxyTunnel:!0,$MARKER,/" "$CHUNK"
grep -qF "$MARKER" "$CHUNK" || { echo "[x] 注入失败，回滚"; cp "$CHUNK.bak-keepalive" "$CHUNK"; exit 1; }
echo "[ok] keepAliveTimeout=600s 已注入（备份: $CHUNK.bak-keepalive）"
