# blaze-rs

[![License: DJ-NCSA v1.0.0](https://img.shields.io/badge/License-DJ--NCSA%20v1.0.0-blue.svg)](https://github.com/DenesJardany/license/blob/v1.0.0/LICENSE)

**Live Website:** **https://denesjardany.github.io/blaze-rs/**

A **100% Rust WebAssembly** serverless peer-to-peer file and text sharing website replacing `blaze.vercel.app`. Works directly online on GitHub Pages or offline by double-clicking [`index.html`](index.html) (`file://`) with zero server required.

## Features

- **100% Rust Compiled to WebAssembly**: Built with `wasm-bindgen`, `web-sys`, `sha1`, and `qrcode` in Rust. No Node.js, no React, no JavaScript build pipeline.
- **Truly Serverless P2P**: Discovers peers in the same room via public WebTorrent WebSocket trackers (`tracker.openwebtorrent.com`, `tracker.webtorrent.dev`, `tracker.novage.com.ua`) and streams files directly browser-to-browser over encrypted WebRTC DataChannels.
- **Zero Cloud Storage**: Files stream in 32 KB binary chunks with backpressure control directly between devices and never touch a server.
- **Standalone `index.html`**: Double-clicking `index.html` works immediately via `file://` without running any server.
- **Ephemeral Rooms + Pure-Rust QR Codes**: Share a room code, copy the room link (`?room=CODE` or `#room=CODE`), or scan the inline SVG QR code generated in Rust.
- **Multi-Peer Targeting & Text Sharing**: Broadcast to all peers or click a single peer to send files or text snippets privately.

## Architecture

```text
index.html        Self-contained standalone website (inlined CSS + Rust WASM)
crates/
  shared/         Shared Rust protocol + binary WebRTC chunk framing
  client/         100% Rust -> WebAssembly app (WebTorrent signaling, WebRTC P2P, QR SVG, UI)
static/           CSS design tokens and source HTML template
```

## Build from Source

### Prerequisites

- Rust toolchain (`rustup`) with the `wasm32-unknown-unknown` target:
  ```bash
  rustup target add wasm32-unknown-unknown
  ```
- `wasm-bindgen-cli` matching `crates/client/Cargo.toml`:
  ```bash
  cargo install wasm-bindgen-cli --version 0.2.131
  ```

### Compile & Bundle

**Windows (PowerShell):**
```powershell
.\build.ps1
```

**Linux / macOS:**
```bash
chmod +x build.sh
./build.sh
```

This outputs the standalone `index.html` in the repository root. Open it directly in any browser or deploy it to any static host (GitHub Pages, Cloudflare Pages, Vercel, Netlify).

## License

This project is licensed under the **Denes Jardany Non-Commercial Source-Available License (`DJ-NCSA v1.0.0`)** - see the [LICENSE](LICENSE) file and the [canonical license repository](https://github.com/DenesJardany/license/blob/v1.0.0/LICENSE) for full terms.

- Free for personal, academic, research, and non-profit educational use (with attribution & share-alike).
- Commercial use requires a separate written license from [Denes Jardany](mailto:denes.jardany@gmail.com).
