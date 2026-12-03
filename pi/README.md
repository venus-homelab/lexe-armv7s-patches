# pi on lexe (armv7s) — undici/WASM workaround

[pi](https://github.com/earendil-works/pi) (AI coding agent) runs on the lexe
armv7s port, but its HTTP stack needs two device-side changes. Both live on the
iPad; this directory keeps the re-applyable patch script.

## Root cause (2026-12-02)

1. lexe armv7s has **no WebAssembly**: upstream lexe's `webassembly` feature
   uses the wasmz engine, which needs Zig 0.17, which has no iOS/armv7s target.
   `typeof WebAssembly === "undefined"` on device.
2. pi's bundled `configureHttpDispatcher()` unconditionally creates
   `new undici.EnvHttpProxyAgent(...)`, calls `undici.setGlobalDispatcher()`,
   then `undici.install()` — replacing `globalThis.fetch` with undici's fetch.
3. undici >= 7 parses HTTP/1 with **llhttp compiled to WebAssembly**
   (`llhttp-wasm.js`), lazy-checked in `lib/dispatcher/client-h1.js`, with no
   JS fallback (even Node core needs WASM for this). Result:
   `ERR_WEBASSEMBLY_NOT_SUPPORTED: ... required for HTTP/1 parsing` on every
   request — before any API key or provider is involved.

## Fix (two parts, complementary)

**Part 1 — device fetch shim (user-built, kept):**
`/var/mobile/.pi/agent/fetch-shim.mjs` re-implements a minimal `fetch` on
`node:http`/`node:https` (status/headers/ReadableStream body/text/json,
AbortSignal, content-length). `/var/mobile/.local/bin/pi` launches via
`/var/mobile/.pi/agent/fetch-shim.mjs` → `pi-entry.mjs` → pi's `cli.js`, so the
shim is installed before the bundle loads. Verified on device: status, streaming
`body.getReader()`, retry backoff all work through it.

**Part 2 — this script:** `./patch-undici-noop.sh` inserts `return;` at the top
of pi's bundled `configureHttpDispatcher()` so undici never replaces the shim.
Without it, `undici.install()` overwrites the shim and the WASM error returns
(observed: shim log shows requests never reaching it). The function originally
returns `undefined` (side-effect only), so a no-op is call-compatible.

```sh
sh pi/patch-undici-noop.sh   # default bundle path; idempotent; keeps .bak-undici
```

Re-run after every `pi update self` (bundle is rewritten; the script locates
the chunk by content marker, not filename). Rollback: restore the
`chunk-*.js.bak-undici` file.

## Status update (M5, 2026-12-02 evening)

With WebAssembly restored in lexe (see `../wasmi-port/DESIGN.md`), this
workaround was **reverted on-device**: the chunk backup was restored and the
launcher runs plain `cli.js` again — pi now uses undici natively
(llhttp-wasm → wasmi) and provider responses surface verbatim. The shim +
patch remain here as a fallback mode (restore `pi.bak-fetchshim` launcher and
re-run `patch-undici-noop.sh` if a no-WASM runtime is ever targeted again).

## Verification (2026-12-02, iPad4)

- shim probe: `fetch("http://<host>:3080/")` → status + streamed body OK
- `pi --provider oc-free --model ... "只回复两个字：收到"` → requests hit the
  relay with correct retry backoff (3s/4.5s/8.6s), errors surface verbatim
  (`400 Model is unavailable`, `429 FreeUsageLimitError` — both upstream-side;
  the relay's free quota was exhausted that day). Client-side chain is fully
  working; no WASM error.

## Update (2026-12-03) — 服役路径不用 fetch-shim；新增 abort 错误名补丁

经设备实测（冒烟 + relay 日志对照）：**pi 1.7.0 的 completion/models 请求
走 bundle 内嵌 undici 直连，不经 globalThis.fetch**——fetch-shim（无论
v1/v2）在服役路径上不生效，只白搭一次 dynamic import 启动开销。launcher
保持直连 `cli.js`（保留 `HERDR_AGENT=pi` 注入供 herdr agent 面板识别）；
shim 与 entry 保留作 fallback 模式。chunk 补丁（`patch-keepalive.sh` +
`patch-abort-name.sh`）直连同样生效。

新增案例：`2026-12-03-informationalerror-aborted.md` — herdr attach 与 pi
启动竞态触发 undici `InformationalError("aborted")` 糊屏，修复为
`RequestAbortedError`（AbortError 语义，pi 静默处理）。
