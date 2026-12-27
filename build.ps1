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

Invoke-Step "Running wasm-bindgen" {
    wasm-bindgen `
      --target web `
      --no-typescript `
      --out-dir "dist\pkg" `
      "target\wasm32-unknown-unknown\release\blaze_client.wasm"
}

Copy-Item "static\index.html" "dist\index.html" -Force
Copy-Item "static\styles.css" "dist\styles.css" -Force

Invoke-Step "Building Rust Axum server" {
    cargo build -p blaze-server --release
}

Write-Host ""
Write-Host "Build complete. Run with:"
Write-Host "  .\target\release\blaze-rs.exe"
