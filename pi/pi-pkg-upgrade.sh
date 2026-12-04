#!/bin/sh
# pi-pkg-upgrade.sh [version] — 设备侧自治升级 pi（npm registry tarball 路线）
#
# 为什么不是 pi update self：wrapper 安装法下 pi 的自更新只认 npm 布局，
# 报 "cannot self-update this installation"。本脚本就是它的替身——
# 宿主 pi-upgrade.sh 不便时（大哥身边没宿主），设备自己拉 registry。
#
# TLS 说明：iOS 10 curl 无 CA 根证（SSL cert problem），用 -k 下载；
# 完整性靠 registry 元数据里的 dist.shasum（SHA1）校验 tarball，
# 损坏/劫持在 sha 层面即暴露。
#
# 用法：
#   pi-pkg-upgrade.sh          # 升到 dist-tags.latest
#   pi-pkg-upgrade.sh 1.8.1    # 指定版本
# 幂等：目标=当前版本时只重跑四件套。可挂 PI_SELF_UPDATE_COMMAND
# （launcher 已 export），之后 `pi update self` 即调本脚本。
set -eu

BASE=/var/mobile/pi-test
PKGDIR=$BASE/node_modules/@earendil-works/pi-coding-agent
NAME=pi-coding-agent
REG="https://registry.npmjs.org/@earendil-works/$NAME"

TARGET="${1:-}"
if [ -z "$TARGET" ]; then
  META=""
  i=0
  while [ $i -lt 3 ]; do
    META=$(curl -sk --max-time 25 "$REG" 2>&1) && [ -n "$META" ] && break
    echo "    metadata 第 $((i+1)) 次尝试失败，重试…"
    i=$((i+1)); sleep 2
  done
  TARGET=$(printf '%s' "$META" | grep -o '"latest":"[^"]*"' | head -1 | cut -d'"' -f4)
fi
[ -n "$TARGET" ] || { echo "[x] 无法解析目标版本（registry 可达?）"; exit 1; }

CUR=""
[ -f "$PKGDIR/package.json" ] && CUR=$(grep -m1 '"version"' "$PKGDIR/package.json" | cut -d'"' -f4)
if [ "$CUR" = "$TARGET" ]; then
  echo "[=] 已是 $TARGET，跳过下载，仅重跑四件套"
  sh /var/mobile/.pi/agent/pi-apply-patches.sh
  exit 0
fi

echo "==> 目标版本: $TARGET（当前 $CUR）"
TGZ="$BASE/pi-$TARGET.tgz"
curl -fsSlk --retry 2 --max-time 300 "$REG/-/$NAME-$TARGET.tgz" -o "$TGZ" || { echo "[x] 下载失败"; rm -f "$TGZ"; exit 1; }

SUM=$(curl -sk --max-time 25 "$REG/$TARGET" 2>/dev/null | grep -o '"shasum":"[0-9a-f]\{40\}"' | head -1 | cut -d'"' -f4)
if [ -n "$SUM" ]; then
  GOT=$(sha1sum "$TGZ" | cut -d' ' -f1)
  [ "$GOT" = "$SUM" ] || { echo "[x] sha1 不符（got $GOT want $SUM）"; rm -f "$TGZ"; exit 1; }
  echo "    sha1 校验通过"
else
  echo "    [!] 未取到 shasum，跳过校验"
fi

echo "==> 换包（旧包备份 .bak-$CUR）"
[ -d "$PKGDIR" ] || { echo "[x] 包目录不存在: $PKGDIR"; exit 1; }
rm -rf "$PKGDIR.bak-latest"
[ -n "$CUR" ] && mv "$PKGDIR" "$PKGDIR.bak-$CUR"
rm -rf "$BASE/stage-upgrade"; mkdir -p "$BASE/stage-upgrade"
tar xzf "$TGZ" -C "$BASE/stage-upgrade"
mv "$BASE/stage-upgrade/package" "$PKGDIR"
chown -R mobile:mobile "$PKGDIR" 2>/dev/null || true
rm -rf "$BASE/stage-upgrade" "$TGZ"
grep -m1 '"version"' "$PKGDIR/package.json"

echo "==> 四件套复位 + 冒烟"
sh /var/mobile/.pi/agent/pi-apply-patches.sh --smoke