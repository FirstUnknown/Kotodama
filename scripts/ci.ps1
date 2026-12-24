$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot -Parent)

$node = $env:NODE_EXE
if (-not $node) {
    $node = (Get-Command node -ErrorAction SilentlyContinue).Source
}
if (-not $node) {
    throw "Node.js не найден. Установите Node.js или задайте переменную окружения NODE_EXE."
}

& $node --check frontend/app.js
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& $node --check frontend/live-control.js
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& $node --check frontend/tauri-bridge.js
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

cargo test --release --workspace --all-targets --locked
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
cargo build --release --locked
exit $LASTEXITCODE
