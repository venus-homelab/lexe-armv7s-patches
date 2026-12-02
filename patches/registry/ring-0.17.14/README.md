# ring-0.17.14 — iOS armv7s (32-bit Apple ARM) assembly support

ring 0.17.14 has two independent gaps that prevent any 32-bit ARM assembly
from being compiled on iOS, leaving `ChaCha20_ctr32_neon` (and all other
perlasm-generated symbols) as undefined references at dyld time.

## Patch 1: `build.rs` — ASM_TARGETS entry

Upstream `ASM_TARGETS` has `(APPLE_ABI, AARCH64, "ios64")` but no
`(APPLE_ABI, ARM, ...)` entry, so `asm_target` resolves to `None` for
`armv7s-apple-ios` and zero `.pl`-generated assembly files are compiled.

Fix: insert `(APPLE_ABI, ARM, "ios32")` before the aarch64 entry.
`arm-xlate.pl` fully supports `ios32` flavour (`.private_extern`,
`.indirect_symbol`, 32-bit pointer width, `__text` section).

## Patch 2: `include/ring-core/target.h` — Apple+ARM asm ban

BoringSSL hardcodes a ban on 32-bit ARM assembly for ALL Apple platforms:

```c
// Disable 32-bit Arm assembly on Apple platforms. The last iOS version that
// supported 32-bit Arm was iOS 10.
#if defined(OPENSSL_APPLE) && defined(OPENSSL_ARM)
#define OPENSSL_ASM_INCOMPATIBLE
#endif
// ... which becomes OPENSSL_NO_ASM
```

This auto-defines `OPENSSL_NO_ASM` for `armv7s-apple-ios`, causing every
assembly file's outer `#if !defined(OPENSSL_NO_ASM) && ...` guard to evaluate
false → object compiles to zero symbols.

Fix: remove the ban. Clang's `armv7s-apple-ios` target assembles the perlasm
`ios32` output correctly (verified: `.o` contains
`_ring_core_0_17_14__ChaCha20_ctr32_neon` as `t` = `.private_extern` local
text symbol).

## Patch 3: pregenerated ios32 assembly (7 files)

Upstream `pregenerated/` ships `linux32` variants of the ARMv4 perlasm output
but no `ios32` variants. Generate them with the host's perl:

```sh
for f in crypto/fipsmodule/aes/asm/bsaes-armv7.pl \
         crypto/fipsmodule/aes/asm/ghash-armv4.pl \
         crypto/fipsmodule/aes/asm/vpaes-armv7.pl \
         crypto/fipsmodule/bn/asm/armv4-mont.pl \
         crypto/chacha/asm/chacha-armv4.pl \
         crypto/fipsmodule/sha/asm/sha256-armv4.pl \
         crypto/fipsmodule/sha/asm/sha512-armv4.pl; do
  name=$(basename "$f" .pl)
  perl "$f" ios32 "pregenerated/${name}-ios32.S"
done
```

The 7 generated `.S` files are mirrored under `pregenerated/` here so the
build does not depend on perl being present.

## Application

Apply all three patches to the USTC registry copy
(`~/.cargo/registry/src/mirrors.ustc.edu.cn-*/ring-0.17.14/`), then
`cargo clean -p ring --target armv7s-apple-ios` before rebuilding.

`cargo clean -p` is required: cargo treats registry sources as immutable and
ignores mtime changes, so `touch build.rs` + fingerprint deletion alone does
NOT trigger a rebuild.
