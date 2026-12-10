// Encodes a WAV with the WebAssembly build and writes the MP3 (sanity check outside the browser).
// usage: node web/node_test.mjs in.wav out.mp3 [vbr value]
import { readFileSync, writeFileSync } from "node:fs";
const [inp, out, vbr = "1", value = "2"] = process.argv.slice(2);
const wasm = readFileSync(new URL("../rust/target/wasm32-unknown-unknown/release/mp3enc.wasm", import.meta.url));
const { instance } = await WebAssembly.instantiate(wasm, {});
const ex = instance.exports;
console.log("imports needed:", WebAssembly.Module.imports(new WebAssembly.Module(wasm)).length);
const b = readFileSync(inp);
// Minimal 16-bit PCM WAV parsing (test files only).
let o = 12, ch = 0, sr = 0, data = null;
while (o + 8 <= b.length) {
  const id = b.toString("ascii", o, o + 4), size = b.readUInt32LE(o + 4);
  if (id === "fmt ") { ch = b.readUInt16LE(o + 10); sr = b.readUInt32LE(o + 12); }
  if (id === "data") data = b.subarray(o + 8, o + 8 + size);
  o += 8 + size + (size & 1);
}
const n = data.length / 2 / ch;
const bufs = [];
for (let c = 0; c < ch; c++) {
  const p = ex.mp3_alloc_f32(n);
  const view = new Float32Array(ex.memory.buffer, p >>> 0, n);
  for (let i = 0; i < n; i++) view[i] = data.readInt16LE((i * ch + c) * 2);
  bufs.push(p);
}
const t0 = performance.now();
const rc = ex.mp3_encode(bufs[0], ch > 1 ? bufs[1] : 0, n, sr, Number(vbr), Number(value), 0);
const dt = (performance.now() - t0) / 1000;
const res = new Uint8Array(ex.memory.buffer, ex.mp3_result_ptr() >>> 0, ex.mp3_result_len() >>> 0).slice();
if (rc !== 0) { console.error("error:", new TextDecoder().decode(res)); process.exit(1); }
writeFileSync(out, res);
console.log(`${out}: ${res.length} bytes, ${(n / sr / dt).toFixed(1)}x realtime`);
