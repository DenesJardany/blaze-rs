# blaze-rs

[![License: DJ-NCSA v1.0.0](https://img.shields.io/badge/License-DJ--NCSA%20v1.0.0-blue.svg)](https://github.com/DenesJardany/license/blob/v1.0.0/LICENSE)

A **100% Rust** peer-to-peer file and text sharing web app inspired by `blaze.vercel.app`. Both the WebAssembly browser frontend (`web-sys` + `wasm-bindgen`) and the signaling/relay backend (`axum` + `tokio`) are written completely in Rust, with a shared strongly-typed protocol crate.

## Features

- **100% Rust Stack**: Shared protocol (`blaze-shared`), WebAssembly client (`blaze-client`), and Axum server (`blaze-server`). No Node.js, no JavaScript build pipeline.
- **Direct WebRTC DataChannel P2P**: Streams files directly device-to-device in 32 KB binary chunks with backpressure flow control.
- **Automatic In-Memory WebSocket Relay Fallback**: If NAT or a firewall prevents a direct WebRTC connection, transfers automatically stream through the room relay in memory with zero disk storage.
- **Ephemeral Rooms + Pure-Rust QR Invites**: Create or join rooms by code, URL (`/?room=CODE`), or an inline SVG QR code generated in Rust. Rooms vanish as soon as the last peer leaves.
- **Multi-Peer Targeting & Text Sharing**: Broadcast to every device in the room or click a single peer to send files or text snippets privately.
- **Dark & Light Themes**: Crisp obsidian-and-ember dark theme and warm paper light theme with full keyboard accessibility.

## Architecture

```text
crates/
  shared/   Shared serde protocol messages + binary P2P chunk framing
  client/   Rust -> WebAssembly frontend (WebRTC DataChannel, WS relay, QR SVG, UI)
  server/   Rust Axum WebSocket signaling/relay server + static asset server
static/     Minimal HTML boot shell + CSS design tokens
```

## Quick Start

### Prerequisites

- Rust toolchain (`rustup`) with the `wasm32-unknown-unknown` target:
  ```bash
  rustup target add wasm32-unknown-unknown
  ```
- `wasm-bindgen-cli` matching the version in `crates/client/Cargo.toml`:
  ```bash
  cargo install wasm-bindgen-cli --version 0.2.131
  ```

### Build & Run

**Windows (PowerShell):**
```powershell
.\build.ps1
.\target\release\blaze-rs.exe
```

**Linux / macOS:**
```bash
chmod +x build.sh
./build.sh
./target/release/blaze-rs
```

Then open `http://127.0.0.1:8080` (or the printed LAN URL from a phone/tablet on the same network).

### Environment Variables

- `BLAZE_HOST` (default `0.0.0.0`): Bind address for the Axum server.
- `BLAZE_PORT` (default `8080`): TCP port.
- `BLAZE_DIST_DIR` (default `./dist`): Directory containing the built frontend assets.

## License

This project is licensed under the **Denes Jardany Non-Commercial Source-Available License (`DJ-NCSA v1.0.0`)** - see the [LICENSE](LICENSE) file and the [canonical license repository](https://github.com/DenesJardany/license/blob/v1.0.0/LICENSE) for full terms.

- Free for personal, academic, research, and non-profit educational use (with attribution & share-alike).
- Commercial use requires a separate written license from [Denes Jardany](mailto:denes.jardany@gmail.com).
