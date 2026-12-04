// pi 启动入口：先装 fetch 补丁，再加载 pi 运行时
// 1.8.0 双层入口适配：cli.js = createRequire(import.meta.url)("./cli-runtime.js")，
// 但 lexe 的 require-of-ESM 路径不填 import.meta.url → createRequire(undefined)
// TypeError。直牵 cli-runtime.js（ESM，import.meta.url 正常）绕过该层。
// 1.7.x 无 cli-runtime.js 时回退 cli.js。enableCompileCache() 一并跳过（增益可忽略）。
import "/var/mobile/.pi/agent/fetch-shim.mjs";
import { existsSync } from "node:fs";
const BASE = "/var/mobile/pi-test/node_modules/@earendil-works/pi-coding-agent/dist/bundle";
const ENTRY = existsSync(`${BASE}/cli-runtime.js`) ? "cli-runtime.js" : "cli.js";
await import(`${BASE}/${ENTRY}`);
