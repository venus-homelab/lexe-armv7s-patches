# 2026-12-03 pi TUI 偶发 "InformationalError: aborted" 糊屏 — 根因与修复

## 症状

通过 herdr（iPad4 GUI）进入 pi，偶发 TUI 糊屏 `InformationalError:
aborted`；退出重进即正常。不写 session jsonl、不进 relay 日志。

## 证据链

| 证据 | 来源 | 结论 |
|---|---|---|
| relay `requests.log` 故障时段（10:56-10:58 UTC）**零请求** | `~/.local/state/oc-free-relay/` | abort 发生在客户端连接建立之前 |
| undici 错误类层次 | bundle grep | `RequestAbortedError extends AbortError`（name=AbortError）；`InformationalError` 是另一支 |
| 糊屏构造点 | `chunk-Q6QBNASS.js` client.js abort handler | 见下 |
| launcher 备份序列 | 设备 `pi.bak-*` | 12-03 白天注入 `HERDR_AGENT=pi` 时，launcher 从 `pi-entry.mjs`（带 shim）被掰直为 `cli.js` |
| 历史 session 错误汇总 | `sessions/*/*.jsonl` | aborted：**0 条**（不进 session）；23 条 `WebAssembly is not supported` 全部在 12-02 白天 = wasm 恢复前历史，非现存 |
| pi 1.7.0 传输路径 | 设备实测（shim 在役冒烟） | `v2 loaded` 有记录，但 completion/models 请求**不经 globalThis.fetch**——bundle 内嵌 undici 直连，fetch-shim 对此链路无效 |

## 根因

undici `client.js` 的 abort handler：

```js
util.errorRequest(client, request, err || new RequestAbortedError),
util.destroy(body),
util.destroy(socket, new InformationalError("aborted"))
```

- 第一行给请求方的错 name=`AbortError`（pi 认识，静默当中断处理）；
- 第三行把 name=`InformationalError` 的错砸向 in-flight dispatch → 漏到
  pi 的错误渲染 → 糊屏。

触发形态：**herdr GUI attach 与 pi 启动竞态**——用户在 pi 就绪前（启动
约 20s 窗口内）按键（Esc=interrupt / Ctrl-C，或 herdr attach 的输入重放），
signal 早于 `request.onRequestStart` 触发，走该分支。偶发、重进正常，完全
吻合。精确归因（herdr 输入重放 vs 用户手动按键）未钉死，但两路触发同归
此分支。

## 修复

`patch-abort-name.sh`：同作用域（client.js 解构列表已验证含
`RequestAbortedError`）把 `InformationalError("aborted")` 换成
`RequestAbortedError`，错误名回归 AbortError 语义 → pi 静默收场。
幂等、按内容标记定位、失败回滚，与 `patch-keepalive.sh` 并列；
`pi update self` 后两个脚本都要重跑。

```sh
sh pi/patch-abort-name.sh   # 设备路径 /var/mobile/.pi/agent/
```

## launcher 决策（同日）

- `HERDR_AGENT=pi` 注入保留（herdr agent 面板 iOS 识别主通道）；
- `pi-entry.mjs`/fetch-shim v2 对 1.7.0 **无效**（不走 globalThis.fetch），
  且多一次 dynamic import 拖慢启动——服役路径回退直连 `cli.js`，
  shim 文件与入口保留备用（README 的 fallback 模式仍然有效）；
- chunk 两补丁（keepalive/abortname）直连同样生效，设备已验证
  `pi --version` = 1.7.0、herdr `agent list` 双 pane 识别 + session 挂载。

## 关联

- 前一案：`2026-12-03-socket-idle-timeout.md`（keepAliveTimeout 600s，
  同为 InformationalError 家族，不同构造点）
- relay 侧保障：`oc-free-relay.ts` idleTimeout 255（见 socket-idle 案）