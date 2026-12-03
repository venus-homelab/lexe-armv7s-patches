// fetch-shim-v2.mjs — pi on lexe 的 globalThis.fetch（undici dispatch-handler 版）
//
// 与 v1（node:http 版，2026-12-02）的区别：传输层从 node:http 换成 undici
// dispatch + 自定义 handler——保住 llhttp-wasm + wasmi 全栈（M5 成果），同时
// 绕开 undici fetch 自带 Response body 的 node:stream 包装层（2026-12-03 设备
// 实证：该包装层在 lexe 上 flaky——短响应能过、长流式必死，consume() 报
// "unusable"；裸 node:stream 与 dispatch-handler 两条路均 17/17 全绿）。
//
// 另一个 lexe 特性：pending promise 不撑住事件循环，流卡死时 loop 排空 →
// JS_FreeRuntime 时 gc_obj_list 非空 → SIGABORT(rc=134)。本 shim 的流由
// handler 事件直接驱动，不产生无主 pending。
//
// 超时姿态：headersTimeout/bodyTimeout=0（pi 的流式意图），keepAliveTimeout
// =600s（池常驻复用；回收交服务端 FIN，lexe 已实证 2ms 内浮出 end/close）。
// pi 配套：cli-runtime.js 去掉 configureHttpDispatcher()（防止 undici.install()
// 覆盖本 shim）；launcher 指回 pi-entry.mjs。
import { Agent } from "/var/mobile/pi-test/node_modules/undici/index.js";
import { appendFileSync } from "node:fs";

const LOG = "/var/mobile/.pi/fetch-shim.log";
const log = (m) => { try { appendFileSync(LOG, new Date().toISOString() + " " + m + "\n"); } catch {} };

const agent = new Agent({
  headersTimeout: 0,
  bodyTimeout: 0,
  keepAliveTimeout: 6e5,
  keepAliveMaxTimeout: 6e5,
});

const origFetch = globalThis.fetch;

class ShimHeaders {
  constructor(init) {
    this._m = new Map();
    if (init instanceof ShimHeaders || (init && typeof init.forEach === "function" && typeof init.get === "function")) {
      init.forEach((v, k) => this.append(k, v));
    } else if (Array.isArray(init)) {
      for (const [k, v] of init) this.append(k, v);
    } else if (init && typeof init === "object") {
      for (const k of Object.keys(init)) this.append(k, init[k]);
    }
  }
  append(k, v) {
    const key = String(k).toLowerCase();
    const cur = this._m.get(key);
    this._m.set(key, cur === undefined ? String(v) : cur + ", " + v);
  }
  set(k, v) { this._m.set(String(k).toLowerCase(), String(v)); }
  get(k) { const v = this._m.get(String(k).toLowerCase()); return v === undefined ? null : v; }
  has(k) { return this._m.has(String(k).toLowerCase()); }
  delete(k) { this._m.delete(String(k).toLowerCase()); }
  forEach(cb, thisArg) { for (const [k, v] of this._m) cb.call(thisArg, v, k, this); }
  entries() { return this._m.entries(); }
  keys() { return this._m.keys(); }
  values() { return this._m.values(); }
  [Symbol.iterator]() { return this._m.entries(); }
}

function abortError() {
  const e = new Error("The operation was aborted");
  e.name = "AbortError";
  return e;
}

async function* iterate(stream) {
  const reader = stream.getReader();
  try { for (;;) { const { value, done } = await reader.read(); if (done) return; yield value; } }
  finally { reader.releaseLock?.(); }
}

function normalizeHeaders(init) {
  const h = new ShimHeaders(init);
  h.set("accept-encoding", "identity");   // dispatcher 层不自动解压，直接要明文
  return h;
}

function toBodyString(body) {
  if (body === undefined || body === null) return undefined;
  if (typeof body === "string") return body;
  if (body instanceof Uint8Array) return Buffer.from(body).toString("utf8");
  if (body instanceof ArrayBuffer) return Buffer.from(new Uint8Array(body)).toString("utf8");
  return String(body);
}

function pickUrl(input) {
  try {
    if (typeof input === "string") return input;
    if (input instanceof URL) return input.href;
    if (input && typeof input.url === "string") return input.url;
  } catch {}
  return undefined;
}

globalThis.fetch = function shimFetch(input, init = {}) {
  const urlStr = pickUrl(input);
  let u;
  try { u = new URL(urlStr ?? "", "http://localhost"); } catch { log(`fallback parse-fail ${String(input).slice(0, 60)}`); return origFetch(input, init); }
  if ((urlStr === undefined) || (u.protocol !== "http:" && u.protocol !== "https:")) {
    log(`fallback url=${urlStr === undefined ? "UNREADABLE(" + (input && input.constructor && input.constructor.name) + ")" : u.protocol}`);   // data:/file: 等交回原生
    return origFetch(input, init);
  }

  const method = (init.method || (input && input.method) || "GET").toUpperCase();
  const headers = normalizeHeaders(init.headers || (input && input.headers));
  const body = toBodyString(init.body);
  const signal = init.signal;

  log(`fetch ${method} ${u.href}`);

  return new Promise((resolve, reject) => {
    if (signal && signal.aborted) { reject(abortError()); return; }

    let resolved = false;
    let streamController = null;   // ReadableStream 的 controller
    let reqController = null;      // undici dispatch 的 controller

    const headerPairs = [];
    headers.forEach((v, k) => headerPairs.push(k, v));

    const opts = {
      origin: u.origin,
      path: u.pathname + u.search,
      method,
      headers: headerPairs,
      headersTimeout: 0,
      bodyTimeout: 0,
    };
    if (body !== undefined) opts.body = body;

    agent.dispatch(opts, {
      onRequestStart(controller) { reqController = controller; },
      onResponseStart(_c, statusCode, rawHeaders, statusMessage) {
        const h = new ShimHeaders();
        for (let i = 0; i + 1 < rawHeaders.length; i += 2) h.append(rawHeaders[i], rawHeaders[i + 1]);
        const status = statusCode;
        let used = false;
        const stream = new ReadableStream({
          start(controller) { streamController = controller; },
          cancel() { try { reqController?.abort?.(abortError()); } catch {} },
        });
        const readAll = async () => {
          if (used) throw new TypeError("Body is unusable");
          used = true;
          const parts = [];
          for await (const c of iterate(stream)) parts.push(Buffer.from(c));
          return Buffer.concat(parts);
        };
        const resp = {
          ok: status >= 200 && status < 300,
          status,
          statusText: statusMessage || "",
          headers: h,
          url: u.href,
          redirected: false,
          type: "basic",
          body: stream,
          get bodyUsed() { return used; },
          async text() { return (await readAll()).toString("utf8"); },
          async json() { return JSON.parse((await readAll()).toString("utf8")); },
          async arrayBuffer() { const b = await readAll(); return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength); },
          async blob() { return new Blob([await readAll()]); },
        };
        resolved = true;
        resolve(resp);
      },
      onResponseData(_c, chunk) {
        try { streamController?.enqueue(new Uint8Array(chunk)); } catch { /* closed */ }
      },
      onResponseEnd() {
        try { streamController?.close(); } catch { /* closed */ }
      },
      onResponseError(_c, err) {
        try { streamController?.error(err); } catch { /* closed */ }
        if (!resolved) { resolved = true; reject(err); }
      },
    });

    if (signal) {
      const onAbort = () => {
        try { reqController?.abort?.(abortError()); } catch {}
        try { streamController?.error(abortError()); } catch {}
        if (!resolved) { resolved = true; reject(abortError()); }
      };
      signal.addEventListener("abort", onAbort, { once: true });
    }
  });
};

globalThis.Headers = globalThis.Headers ?? ShimHeaders;
log("v2 loaded (undici dispatch-handler transport)");
