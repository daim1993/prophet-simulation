#!/bin/bash
# Browser engine, desktop program and single-file page. Runs on Linux, or in
# Git Bash on Windows.
set -e
cd "$(dirname "$0")"
RUSTFLAGS="-C target-feature=+simd128 -C link-arg=--allow-undefined" cargo build --release --locked --lib --no-default-features --target wasm32-unknown-unknown
STATIC=; case "$(uname -s)" in MINGW*|MSYS*) STATIC="-C target-feature=+crt-static";; esac
RUSTFLAGS="-C target-cpu=x86-64-v3 $STATIC" cargo build --release --locked --bin prophet
./target/release/prophet bundle target/wasm32-unknown-unknown/release/prophet_engine.wasm index.html
