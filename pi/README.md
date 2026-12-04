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

## Update (2026-12-04) —服役四件套复位；"completion 静默 hang" 根因是 undici.install() 覆盖 shim

**2026-12-03 傍晚的"pi 1.7.0 不走 globalThis.fetch、shim 服役无效"结论是误判**
（当时只观察到 shim log 无 fetch 行就下了结论，违反准则 1）。真相：

- 设备探针实证：`globalThis.fetch = X` 后，自由标识符 `fetch`（SDK
  `getDefaultFetch()` 返回的就是它）解析到 X ✓；
- 真正拦住 shim 的是 pi 的 `configureHttpDispatcher()` → `undici.install()：
  **在 bundle 装载时把 shim 覆盖掉**，SDK 随后拿到的就是原味 undici fetch；
- 原味 undici fetch 的 body 流在 lexe 上 hang（2026-12-04 实证：TUI 空转
  128s，relay 侧 2s 就 200——响应头到了、流不出字）。

**修复 = 完整四件套**（`pi update self` 后一键复位）：
```sh
sh /var/mobile/.pi/agent/pi-apply-patches.sh            # 复位+结构自验
sh /var/mobile/.pi/agent/pi-apply-patches.sh --smoke    # 追加真实冒烟（真调上游）
```
入口脚本 `pi-apply-patches.sh`：①launcher 检查/复位（pi-entry.mjs 入口 +
`HERDR_AGENT=pi`，Safety net——update 不动 launcher）；②按序重跑三个 chunk
补丁脚本（各自幂等、按内容标记定位、失败自带回滚）；③结构自验（三标记 +
`pi --version`）；④可选 `--smoke` 真实链路冒烟。底层补丁脚本亦可单独重跑：
1. launcher → `pi-entry.mjs`（shim v2 先行装载；保留 `HERDR_AGENT=pi`）
2. `patch-undici-noop.sh`（复活：noop `configureHttpDispatcher`，理由从
   no-WASM 改为"防 install() 覆盖 shim"，脚本头注释已更新）
3. `patch-keepalive.sh`（shim 自带 Agent 已 0 超时，补丁保留兼容）
4. `patch-abort-name.sh`（InformationalError→RequestAbortedError，防糊屏）

验证（2026-12-04 00:59Z，配额恢复后）：`pi -p ... --mode json` 经 relay
打真上游——shim log 首现 `fetch POST .../chat/completions`，
`stopReason:"stop"`、duration 2.4s、流式完整返回。pending：herdr TUI 目
验（挂起中的 pane 需重进生效）。

案例：`2026-12-03-informationalerror-aborted.md`（糊屏，已修）、
`2026-12-04-*` 并入 `2026-12-03-socket-idle-timeout.md` 家族。
