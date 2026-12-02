import { readFileSync, writeFileSync } from "node:fs";
for (const name of ["llhttp-wasm.js", "llhttp_simd-wasm.js"]) {
  const src = readFileSync(name, "utf8");
  const m = src.match(/wasmBase64 = '([^']+)'/);
  const buf = Buffer.from(m[1], "base64");
  writeFileSync(name.replace(".js", ".wasm"), buf);
  const mod = new WebAssembly.Module(buf);
  console.log("=====" + name, buf.length + " bytes");
  console.log("imports:", JSON.stringify(WebAssembly.Module.imports(mod), null, 0));
  console.log("exports:", JSON.stringify(WebAssembly.Module.exports(mod), null, 0));
}
