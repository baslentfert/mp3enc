// Encodes a WAV with the WebAssembly build and writes the MP3 (sanity check outside the browser).
// usage: node web/node_test.mjs in.wav out.mp3 [vbr value [piece]]   (piece > 0: stream encoder,
// that many samples per call)
import { readFileSync, writeFileSync } from "node:fs";
const [inp, out, vbr = "1", value = "2", pieceArg = "0"] = process.argv.slice(2);
const piece = Number(pieceArg);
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
const sample = (i, c) => data.readInt16LE((i * ch + c) * 2);
const result = () => new Uint8Array(ex.memory.buffer, ex.mp3_result_ptr() >>> 0, ex.mp3_result_len() >>> 0).slice();
const fail = () => { console.error("error:", new TextDecoder().decode(result())); process.exit(1); };
let res;
const t0 = performance.now();
if (piece > 0) {
  // Streaming: `piece` samples per call through fixed buffers; memory independent of n.
  const s = ex.mp3_stream_new(sr, ch, Number(vbr), Number(value), 0);
  if (s === 0) fail();
  const bufs = Array.from({ length: ch }, () => ex.mp3_alloc_f32(piece));
  const parts = [];
  for (let start = 0; start < n; start += piece) {
    const len = Math.min(piece, n - start);
    for (let c = 0; c < ch; c++) {
      const view = new Float32Array(ex.memory.buffer, bufs[c] >>> 0, len);
      for (let i = 0; i < len; i++) view[i] = sample(start + i, c);
    }
    if (ex.mp3_stream_encode(s, bufs[0], ch > 1 ? bufs[1] : 0, len) !== 0) fail();
    parts.push(result());
  }
  if (ex.mp3_stream_finish(s) !== 0) fail();
  parts.push(result());
  if (ex.mp3_stream_tag(s) !== 0) fail();
  const tag = result();
  ex.mp3_stream_free(s);
  res = new Uint8Array(parts.reduce((a, p) => a + p.length, 0));
  let o = 0;
  for (const p of parts) { res.set(p, o); o += p.length; }
  res.set(tag, 0);
} else {
  const bufs = [];
  for (let c = 0; c < ch; c++) {
    const p = ex.mp3_alloc_f32(n);
    const view = new Float32Array(ex.memory.buffer, p >>> 0, n);
    for (let i = 0; i < n; i++) view[i] = sample(i, c);
    bufs.push(p);
  }
  if (ex.mp3_encode(bufs[0], ch > 1 ? bufs[1] : 0, n, sr, Number(vbr), Number(value), 0) !== 0) fail();
  res = result();
}
const dt = (performance.now() - t0) / 1000;
writeFileSync(out, res);
console.log(`${out}: ${res.length} bytes, ${(n / sr / dt).toFixed(1)}x realtime, wasm memory ${(ex.memory.buffer.byteLength / 1048576).toFixed(0)} MB`);
