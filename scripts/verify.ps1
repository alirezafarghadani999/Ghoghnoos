param([switch]$Benchmark)
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw 'Rust/Cargo is not installed or is not on PATH.'
    }
    cargo check --locked
    if ($LASTEXITCODE -ne 0) { throw 'cargo check failed' }
    cargo test --locked
    if ($LASTEXITCODE -ne 0) { throw 'cargo test failed' }
    cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw 'Release build failed' }
    if ($Benchmark) {
        cargo test --release --locked benchmark_large_plan -- --ignored --nocapture
        if ($LASTEXITCODE -ne 0) { throw 'Benchmark failed' }
    }
    Write-Host 'Build and tests completed. Executable: target\release\ghoghnoos.exe' -ForegroundColor Green
} finally {
    Pop-Location
}
