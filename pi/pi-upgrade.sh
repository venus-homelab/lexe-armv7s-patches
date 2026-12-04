#!/bin/sh
# pi-upgrade.sh [version|latest] — 宿主侧一键升级 iPad 上的 pi
#
# 路线：宿主 npm pack（CA 完整、无 iOS 10 curl 根证问题）→ cat|ssh 流传
# （md5 设备侧复核）→ 设备换包（旧包备份）→ pi-apply-patches.sh 四件套
# + --smoke 真链路冒烟。大哥手边没宿主时，设备上直接
# `sh /var/mobile/.pi/agent/pi-pkg-upgrade.sh [version]`（已挂
# PI_SELF_UPDATE_COMMAND，`pi update self` 也行）。
#
# 用法：pi-upgrade.sh            # latest
#       pi-upgrade.sh 1.8.1      # 指定版本
#       PI_DEVICE=<ssh-alias> pi-upgrade.sh   # 设备别名非常规时
set -eu

VERSION="${1:-latest}"
DEVICE="${PI_DEVICE:-ipad}"
NAME=pi-coding-agent
WORK="$HOME/homelab/tmp/pi-pkg"
BASE=/var/mobile/pi-test
PKGDIR=$BASE/node_modules/@earendil-works/$NAME
APPLY="sh /var/mobile/.pi/agent/pi-apply-patches.sh"

mkdir -p "$WORK"
cd "$WORK"
rm -f "$NAME"-*.tgz
echo "==> [1/5] 宿主 npm pack @earendil-works/$NAME@$VERSION"
npm pack "@earendil-works/$NAME@$VERSION" >/dev/null 2>&1
TGZ=$(ls -t "$NAME"-*.tgz | head -1)
[ -n "$TGZ" ] || { echo "[x] npm pack 无产物"; exit 1; }
V=$(printf '%s' "$TGZ" | sed "s/^$NAME-//;s/\.tgz$//")
echo "    打包版本: $V（$TGZ）"

echo "==> [2/5] 传输 + md5 复核"
cat "$TGZ" | ssh "$DEVICE" "cat > $BASE/pi-$V.tgz && md5sum $BASE/pi-$V.tgz"
LOCAL=$(md5sum "$TGZ" | cut -d' ' -f1)
REMOTE=$(ssh "$DEVICE" "md5sum $BASE/pi-$V.tgz" | cut -d' ' -f1)
[ "$LOCAL" = "$REMOTE" ] || { echo "[x] md5 不符（$LOCAL vs $REMOTE）"; exit 1; }
echo "    md5 OK: $LOCAL"

echo "==> [3/5] 设备换包"
ssh "$DEVICE" "
  set -eu
  CUR=''
  [ -f $PKGDIR/package.json ] && CUR=\$(grep -m1 '\"version\"' $PKGDIR/package.json | cut -d'\"' -f4)
  echo \"    当前: \$CUR → $V\"
  [ \"\$CUR\" = \"$V\" ] && { echo '[=] 已同版本，跳过换包'; exit 0; }
  rm -rf \$(dirname $PKGDIR)/.$NAME.bak-latest 2>/dev/null || true
  [ -n \"\$CUR\" ] && mv $PKGDIR \$(dirname $PKGDIR)/.bak-$NAME-\$CUR
  rm -rf $BASE/stage-upgrade && mkdir -p $BASE/stage-upgrade
  tar xzf $BASE/pi-$V.tgz -C $BASE/stage-upgrade
  mv $BASE/stage-upgrade/package $PKGDIR
  chown -R mobile:mobile $PKGDIR 2>/dev/null || true
  rm -rf $BASE/stage-upgrade $BASE/pi-$V.tgz
  grep -m1 '\"version\"' $PKGDIR/package.json
" || { echo "[x] 换包失败（回滚: mv .bak 回 $PKGDIR）"; exit 1; }

echo "==> [4/5] 四件套复位 + 冒烟（--smoke 真调上游）"
ssh "$DEVICE" "$APPLY --smoke" || { echo "[x] 复位失败——看上方标记诊断"; exit 1; }

echo "==> [5/5] herdr 侧确认（agent 面板识别 pi）"
ssh "$DEVICE" "/var/mobile/.local/bin/herdr agent list 2>&1 | grep -o '\"agent\":\"[^\"]*\"' | sort | uniq -c"
echo "==> 升级完成。herdr 里重进 pane 验收。"