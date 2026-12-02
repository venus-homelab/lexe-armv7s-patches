# lexe-armv7s-patches

All local changes required to run
[lexe](https://github.com/Ray-D-Song/lexe) (LLRT fork) on iPad4 (armv7s /
iOS 10.3.3). The full-tree working copy lives locally (`~/homelab/lexe-src`,
no remote); this repo holds only the diffs so they replay onto any fresh
checkout.

## Layout

| Path | What |
|---|---|
| `patches/lexe-src-changes.patch` | `git apply`-able diff of our edits to lexe's own files: webassembly/snmalloc removal from base features, size_t `u64`→`qjs::size_t`, fs stream-class graceful skip, `.cargo/config.toml` linker |
| `patches/registry/users-0.11.0/` | `users` 0.11.0 iOS cfg gates (base.rs + README with rationale) |
| `patches/registry/ring-0.17.14/` | `ring` 0.17.14: ASM_TARGETS ios32 entry, Apple+ARM asm ban removal (build.rs, target.h), 7 pregenerated ios32 `.S` files |
| `vendor/rquickjs-sys/src/bindings/armv7s-apple-ios.rs` | bindgen-generated QuickJS bindings (Apple ABI: double align = 4) |
| `scripts/ios-cc.sh` | armv7s cc-wrapper for C deps (clang compile + cctools ld64 link) |
| `scripts/ios-link.sh` | Rust→iOS armv7s link driver (+ compat archive append) |
| `scripts/build-compat.sh` + `scripts/ios-compat-armv7s.c` | armv7s libios-compat stubs (utimensat etc.) |
| `scripts/shims/` | ar/ranlib → llvm-ar darwin-format shims |
| `patches/lexe_fs/lib.rs.orig` | pre-pitch backup of the fs file we edited |
| `pi/` | device-side patches for running pi on lexe (undici WASM workaround) |
| `wasmi-port/` | in-progress: wasmi engine shim to restore WebAssembly (see `wasmi-port/DESIGN.md`) |

## Apply

```sh
./apply-all.sh /path/to/lexe-src
```

Replays everything onto a fresh checkout (see script header for revert notes).

## Build recipe (host)

```sh
# 1. JS bundle FIRST — bundle/js/ is QuickJS bytecode source and is NOT in
#    a plain clone. node_modules needs esbuild (JS + @esbuild SAME version),
#    chai, readable-stream, pretty-format.
cd /path/to/lexe-src
node build.mjs

# 2. registry patches (apply-all.sh does this; cargo clean forces rebuild)
cargo clean -p ring --target armv7s-apple-ios

# 3. build
export PATH=$HOME/.cargo/bin:/path/to/lexe-src/scripts/shims:$PATH
export RUSTUP_TOOLCHAIN=nightly
export SDKROOT=$HOME/ios-tool/iPhoneOS10.3.sdk
export RUSTFLAGS="-C target-feature=-neon -C debuginfo=0"
export CARGO_PROFILE_DEV_DEBUG=0
export IOS_SYSROOT=$SDKROOT
export IOS_LD64=$HOME/ios-tool/x-ld64/bin/x86_64-apple-darwin13.4.0-ld
export IOS_STUBDIR=$HOME/ios-tool
export CC_armv7s_apple_ios=/path/to/lexe-src/scripts/ios-cc.sh
export AR_armv7s_apple_ios=$HOME/ios-armv7-builder/tools/darwin-ar
export RANLIB_armv7s_apple_ios=$HOME/ios-armv7-builder/tools/darwin-ranlib
cargo build -j 2 -Zbuild-std=panic_abort,core,std --target armv7s-apple-ios -p lexe

# 4. deploy
ssh ipad 'cat > /var/mobile/.local/bin/lexe.new' < target/armv7s-apple-ios/debug/lexe
ssh ipad 'test -s /var/mobile/.local/bin/lexe.new && mv /var/mobile/.local/bin/lexe.new /var/mobile/.local/bin/lexe && chmod 755 /var/mobile/.local/bin/lexe && chown mobile:mobile /var/mobile/.local/bin/lexe && ldid -S /var/mobile/.local/bin/lexe'
```

## Result

lexe runs on iPad4: `console.log`, `fs` sync APIs, `crypto.createHash`,
`path.join`, `require()` of node_modules packages all verified on device.
`pi` (AI coding agent) also runs end-to-end over a `node:http`-based fetch shim
— see `pi/README.md`.

Known gaps: `node:webassembly` removed (wasmz needs Zig 0.17, no iOS target;
undici-based HTTP therefore needs the `pi/` workaround — a wasmi-engine port
is planned to restore it), snmalloc removed on iOS.