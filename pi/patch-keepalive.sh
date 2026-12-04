#!/bin/sh
# patch-keepalive.sh — EnvHttpProxyAgent keepAliveTimeout 600s（按内容标记定位）
#
# 根因（2026-12-03 设备实证）：pi 的 configureHttpDispatcher() 创建
# EnvHttpProxyAgent 时只设 headersTimeout/bodyTimeout（默认 300s），未设
# keepAliveTimeout → undici 用默认 4s 自毁闲置连接并附带 InformationalError
# ("socket idle timeout")。pi 的 agent 工具循环秒级连发，反复踩"销毁进行中
# vs 新请求派发"的竞态窗口，错误漏到 TUI。
#
# 补丁：给 dispatcher 选项注入 keepAliveTimeout=600s。会话期间连接常驻复用；
# 服务端（bun relay，idleTimeout 255s）的 FIN 成为唯一回收路径。
# 注：服役路径上 fetch-shim v2 的 Agent 已自设 0 超时，本补丁是兼容层
# （noop 补丁失效时兜底）。
#
# 幂等：内容标记。pi update self 覆盖 bundle 后重跑即可（chunk 文件名
# hash 会变，本脚本按内容定位，2026-12-04 起不再依赖文件名）。
set -eu

BUNDLE="${1:-/var/mobile/pi-test/node_modules/@earendil-works/pi-coding-agent/dist/bundle}"
OLD='allowH2:!1,proxyTunnel:!0,'
NEW='allowH2:!1,proxyTunnel:!0,keepAliveTimeout:6e5,keepAliveMaxTimeout:6e5,'

CHUNKS=$(grep -lF "$NEW" "$BUNDLE"/chunks/chunk-*.js 2>/dev/null || true)
if [ -n "$CHUNKS" ]; then
    echo "[=] 已打过补丁，跳过（$(echo "$CHUNKS" | wc -l | tr -d ' ') 处）"
    exit 0
fi

CHUNKS=$(grep -lF "$OLD" "$BUNDLE"/chunks/chunk-*.js 2>/dev/null || true)
CNT=$(echo "$CHUNKS" | grep -c . || true)
[ "$CNT" = "1" ] || { echo "[x] 注入点不唯一（$CNT 个文件命中；pi 版本变了? 重新定位 configureHttpDispatcher）"; exit 1; }

CHUNK="$CHUNKS"
cp "$CHUNK" "$CHUNK.bak-keepalive"
sed -i "s|$OLD|$NEW|" "$CHUNK"
grep -qF "$NEW" "$CHUNK" || { echo "[x] 注入失败，回滚"; cp "$CHUNK.bak-keepalive" "$CHUNK"; exit 1; }
echo "[ok] keepAliveTimeout=600s 已注入（$(basename "$CHUNK")，备份: $(basename "$CHUNK").bak-keepalive）"