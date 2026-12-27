#!/usr/bin/env bash
set -euo pipefail

echo "==> Building Rust WASM client..."
cargo build -p blaze-client --target wasm32-unknown-unknown --release

echo "==> Running wasm-bindgen..."
mkdir -p dist/pkg
wasm-bindgen \
  --target web \
  --no-typescript \
  --out-dir dist/pkg \
  target/wasm32-unknown-unknown/release/blaze_client.wasm

cp static/index.html dist/index.html
cp static/styles.css dist/styles.css

echo "==> Building Rust Axum server..."
cargo build -p blaze-server --release

echo ""
echo "Build complete. Run with:"
echo "  ./target/release/blaze-rs"
