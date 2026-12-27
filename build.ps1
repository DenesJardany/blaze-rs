$ErrorActionPreference = "Stop"

$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

function Invoke-Step {
    param([string]$Label, [scriptblock]$Action)
    Write-Host "==> $Label"
    & $Action
    if ($LASTEXITCODE -ne 0) {
        throw "Step failed with exit code ${LASTEXITCODE}: $Label"
    }
}

Invoke-Step "Building Rust WASM client" {
    cargo build -p blaze-client --target wasm32-unknown-unknown --release
}

New-Item -ItemType Directory -Force -Path "dist\pkg" | Out-Null

Invoke-Step "Running wasm-bindgen (no-modules for file:// + static hosting)" {
    wasm-bindgen `
      --target no-modules `
      --no-typescript `
      --out-dir "dist\pkg" `
      "target\wasm32-unknown-unknown\release\blaze_client.wasm"
}

Write-Host "==> Bundling self-contained standalone index.html"
$css = [IO.File]::ReadAllText((Resolve-Path "static\styles.css"))
$js  = [IO.File]::ReadAllText((Resolve-Path "dist\pkg\blaze_client.js")).Replace("</script>", "<\/script>")
$wasmB64 = [Convert]::ToBase64String([IO.File]::ReadAllBytes((Resolve-Path "dist\pkg\blaze_client_bg.wasm")))

$html = @"
<!DOCTYPE html>
<html lang="en" data-theme="dark">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>blaze-rs - Instant Rust P2P File Transfer</title>
  <meta name="description" content="Direct peer-to-peer file and text sharing in your browser, built in 100% Rust and WebAssembly. Serverless WebRTC, no accounts, no cloud storage.">
  <meta name="theme-color" content="#0f0f11">
  <link rel="preconnect" href="https://fonts.googleapis.com">
  <link rel="preconnect" href="https://fonts.gstatic.com" crossorigin>
  <link href="https://fonts.googleapis.com/css2?family=JetBrains+Mono:wght@400;500;600&family=Plus+Jakarta+Sans:wght@400;500;600;700&family=Space+Grotesk:wght@500;600;700&display=swap" rel="stylesheet">
  <style>
$css
  </style>
</head>
<body>
  <div id="app">
    <div class="boot-shell">
      <div class="boot-mark" aria-hidden="true"></div>
      <p class="boot-label">Loading Rust WebAssembly module...</p>
    </div>
  </div>
  <div id="toast-region" class="toast-region" role="status" aria-live="polite" aria-atomic="true"></div>
  <script>
$js
  </script>
  <script>
    (function () {
      const b64 = "$wasmB64";
      const bin = atob(b64);
      const bytes = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
      wasm_bindgen({ module_or_path: bytes }).catch(function (err) {
        const app = document.getElementById("app");
        if (app) {
          app.innerHTML = '<div class="boot-shell"><p class="boot-error">Failed to start Rust WebAssembly: ' + String(err) + '</p></div>';
        }
      });
    })();
  </script>
</body>
</html>
"@

$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
[IO.File]::WriteAllText((Join-Path (Get-Location) "index.html"), $html, $utf8NoBom)

$sizeKb = [math]::Round((Get-Item "index.html").Length / 1KB, 1)
Write-Host ""
Write-Host "Build complete: index.html ($sizeKb KB) - double-click to open or deploy as a static website."
