# wasmi probe — ground-truth fixtures

Cross-compile + run proof that wasmi works on armv7s-apple-ios with undici's
llhttp-wasm. See ../DESIGN.md §0.

- `llhttp-wasm.wasm` / `llhttp_simd-wasm.wasm` — extracted from undici 8.12.4
  `lib/llhttp/*.js` via `extract.mjs` (host Node decodes the base64 payload).
- `src/main.rs` — embeds the non-SIMD binary, stubs the 8 `env` callbacks with
  dynamically-typed `Func::new` returning 0, allocates a parser, feeds an HTTP
  response through `llhttp_execute`, expects rc=0.

```sh
# host sanity
cargo run
# armv7s (env from the main README build recipe)
cargo build -Zbuild-std=panic_abort,core,std --target armv7s-apple-ios
cat target/armv7s-apple-ios/debug/wasmi-probe | ssh ipad 'cat > /var/mobile/wasmi-probe && chmod 755 /var/mobile/wasmi-probe && chown mobile:mobile /var/mobile/wasmi-probe && ldid -S /var/mobile/wasmi-probe && /var/mobile/wasmi-probe'
```
