#!/bin/sh
# The TypeRule engine for the sandbox: compiler + runtime in WebAssembly
# (site/.vitepress/theme/sandbox/wasm), built from the crates of this repository.
set -e
core="$(cd "$(dirname "$0")/../.." && pwd)"
out="$core/site/.vitepress/theme/sandbox/wasm"
(cd "$core" && cargo build -p typerule-wasm --release --target wasm32-unknown-unknown)
# where cargo put it (target/, or a target folder shared with other checkouts)
target=$(cd "$core" && cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
wasm-bindgen --target web --no-typescript --out-dir "$out" "$target/wasm32-unknown-unknown/release/typerule_wasm.wasm"
if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt -Oz --enable-bulk-memory --enable-nontrapping-float-to-int -o "$out/typerule_wasm_bg.wasm" "$out/typerule_wasm_bg.wasm"
fi
ls -lh "$out"
