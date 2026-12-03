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
export CARGO_PROFILE_DEV_DEBUG=0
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
echo "LEXE BUILD OK ($PROFILE)"
