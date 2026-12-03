# 2026-12-03 "InformationalError: socket idle timeout" 根因与修复

## 症状

pi 在 iPad4 上报 `InformationalError: socket idle timeout`，200 SSE 会话
从未走通（400/429 等错误响应一直正常）。

## 证据链（探针逐环）

| 层 | 测试 | 结果 |
|---|---|---|
| 网络 | 宿主↔设备 curl | 0.5ms / 9ms 全绿 |
| lexe socket EOF | FIN 后 end/close 事件 | 2ms 内精确浮出 |
| 裸 node:stream Readable | 30 chunk 异步迭代 | 3/3 |
| dispatch-handler 流式（40 execute） | 本地 SSE 端点 | 全过 |
| **undici fetch + SSE body 消费** | 同端点 | **8/8 必挂** |
| **undici fetch + 大响应 text()** | 同端点 | **4/5 挂**（含 SEGFAULT） |
| GET 短体（无内部 grow） | /v1/models | 全过 |

崩溃形态三连：`malloc: incorrect checksum for freed object` / SIGSEGV /
`JS_FreeRuntime` 断言（gc_obj_list 非空）。

## 根因

1. **llhttp.wasm 的 memory 声明 min=2 页、max=无界**。流式解析时 wasm
   内部 dlmalloc 扩堆 → 执行 `memory.grow` 指令——**不经过宿主 API**。
2. **wasmi_core 的 `ByteBuffer::grow_vec` 用 `Vec::try_reserve`** ——
   realloc 搬家，`self.ptr` 更新，旧块被 free。
3. 宿主侧所有从 `data_ptr()` 派生的引用（lexe 的镜像同步、undici 的
   llhttp 视图、快照）全部悬垂 → undici 写下一 chunk = **写已释放块**。
4. lexe 的 net 数据回调在**同步调用栈**内送达 → fetch 内部状态机被同步
   贯穿，放大成各类次生错误（含 keep-alive InformationalError 漏到 TUI）。

附带两处独立地雷（同日修复）：
- `web/fetch/index.js` 的 `p = null`：响应同步到达时 `return p.promise`
  撞 undefined；
- `fetchFinale` 的 `stream.finished()`：lexe 原生 web 流没有
  `kIsClosedPromise` 内部态，eosWeb 直接 TypeError。

## 修复（三层）

1. **wasmi_core（根治）**：vendor 到
   `wasmi-port/vendor/wasmi-core-pinned`，`ByteBuffer::new_pinned` 在
   创建期按 declared max（无界封顶 256MB）`alloc_zeroed` 大块——calloc
   → mmap 懒零页，不触物理 RSS。此后 grow 只 set_len，指针永不移动。
   lexe-src `[patch.crates-io]` 挂载，重建即生效。
2. **pi 配套（设备）**：`pi/patch-keepalive.sh`（keepAliveTimeout 600s，
   池回收交服务端 FIN）；`pi/fetch-shim-v2.mjs`（dispatch-handler 版
   fetch，绕开 undici fetch body 的 flaky 流包装）；standalone undici 的
   `p=null`/`finished` 两处降级（设备 node_modules 已改）。
3. **relay（宿主）**：`oc-free-relay.ts` Bun.serve `idleTimeout: 255`
   （默认 10s 会在上游推理静默时掐设备连接）。

## 验证

- 本地 SSE 仿真端点（8995，40 chunk 流式 + 24KB 大响应）：SSE 8/8、
  big 5/5、L6 fetch-stream 3/3（修复前 8/8 挂死）。
- pi 单轮 + **工具循环**（bash 真执行 + 二次模型调用）：rc=0 全通，
  agent_end 完整。
- pi 对 429（配额耗尽）：错误原文优雅 surface，rc=1（M5 行为保持）。

## 重建注意

- `pi update self` 后重跑 `pi/patch-keepalive.sh`；standalone undici 的
  两处降级需重打（见本文件"附带"）。
- relay 是宿主 `~/.local/bin/oc-free-relay.ts`，重启即生效。
- 流式 200 端到端的最终确认依赖 relay 配额恢复（本轮被今日压测打光）。
