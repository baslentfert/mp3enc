#!/usr/bin/env python3
"""Builds web/dist/mp3-encoder.html: the Rust encoder as WebAssembly, inlined into the page.

    cargo build --release --lib --target wasm32-unknown-unknown --manifest-path rust/Cargo.toml
    python3 web/build.py
"""
import base64, os

HERE = os.path.dirname(os.path.abspath(__file__))
wasm = os.path.join(HERE, "..", "rust", "target", "wasm32-unknown-unknown", "release", "mp3enc.wasm")
with open(wasm, "rb") as f:
    b64 = base64.b64encode(f.read()).decode()
with open(os.path.join(HERE, "encoder.template.html")) as f:
    page = f.read().replace("__WASM_BASE64__", b64)
os.makedirs(os.path.join(HERE, "dist"), exist_ok=True)
out = os.path.join(HERE, "dist", "mp3-encoder.html")
with open(out, "w") as f:
    f.write(page)
print(f"wrote {out} ({len(page) // 1024} KB)")
