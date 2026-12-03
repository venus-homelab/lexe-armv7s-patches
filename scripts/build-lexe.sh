#!/bin/bash
# build-lexe.sh — lexe armv7s 构建（含 wasmi_core 钉死补丁）。
# 铁律：export 逐行（同链 export A=1 B=$A 拿空值）；build 与 deploy 分离。
set -euo pipefail
export PATH="$HOME/.cargo/bin:$HOME/homelab/lexe-src/scripts/shims:$PATH"
export RUSTUP_TOOLCHAIN=nightly
export SDKROOT="$HOME/ios-tool/iPhoneOS10.3.sdk"
export IOS_SYSROOT="$SDKROOT"
export IPHONEOS_DEPLOYMENT_TARGET=10.3
export IOS_LD64="$HOME/ios-tool/x-ld64/bin/x86_64-apple-darwin13.4.0-ld"
export IOS_STUBDIR="$HOME/ios-tool"
export RUSTFLAGS="-C target-feature=-neon -C debuginfo=0"
export TMPDIR="$HOME/homelab/tmp"   # 准则0: 构建/链接临时文件走根分区,不经 /tmp(usquota 边缘会顶穿工具后端)
export CARGO_PROFILE_DEV_DEBUG=0
# 防 target 目录失控(2026-12-03 清理 6.3G 复盘): 增量缓存是 fingerprint churn
# 放大器(改 patch/RUSTFLAGS 就整体失效重开),关闭它;debug 产物体积是 release
# 的 ~10 倍(181MB vs 17MB),diagnostic 用完即清,别躺进下一次清理日。
export CARGO_INCREMENTAL=0
export CC_armv7s_apple_ios="$HOME/homelab/lexe-src/scripts/ios-cc.sh"
export AR_armv7s_apple_ios="$HOME/ios-armv7-builder/tools/darwin-ar"
export RANLIB_armv7s_apple_ios="$HOME/ios-armv7-builder/tools/darwin-ranlib"

cd "$HOME/homelab/lexe-src"
PROFILE="${PROFILE:-release}"   # release(默认,优化) | debug(带 QuickJS/wasmi 断言,诊断用)
if [ "$PROFILE" = "release" ]; then
  REL="-Zbuild-std=panic_abort,core,std --release"
  BIN="$HOME/homelab/lexe-src/target/armv7s-apple-ios/release/lexe"
else
  REL="-Zbuild-std=panic_abort,core,std"
  BIN="$HOME/homelab/lexe-src/target/armv7s-apple-ios/debug/lexe"
fi
cargo build -q -j 2 $REL --target armv7s-apple-ios -p lexe
test -s "$BIN" || { echo "BUILD FAILED: $BIN missing/empty"; exit 1; }
mkdir -p "$HOME/homelab/lexe-armv7s-patches/out"
cp "$BIN" "$HOME/homelab/lexe-armv7s-patches/out/lexe-$PROFILE"
ls -la "$HOME/homelab/lexe-armv7s-patches/out/lexe-$PROFILE"
# debug 产物占 ~10 倍空间,拷走即清 target 里的 profile 目录(下一次 PROFILE=debug
# 会全量重建,诊断路径可接受);release 保留(增量重建只花分钟级)。
if [ "$PROFILE" = "debug" ]; then
  rm -rf "$HOME/homelab/lexe-src/target/armv7s-apple-ios/debug"
  echo "debug target dir 已清(防 6.3G 复发;rebuild: PROFILE=debug $0)"
fi
echo "LEXE BUILD OK ($PROFILE)"
