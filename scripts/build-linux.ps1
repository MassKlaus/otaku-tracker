# Builds a standalone Linux x86_64 single binary into dist/single/otaku-tracker using Docker.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$jar = Join-Path $root 'bridge/dist/otaku-bridge.jar'

if (-not (Test-Path $jar)) {
    Push-Location (Join-Path $root 'bridge')
    try {
        gradle shadowJar --console=plain -q
        if ($LASTEXITCODE) { throw 'The source engine did not build.' }
    } finally { Pop-Location }
}

$image = 'otaku-tracker-linux-builder:latest'
docker build -f (Join-Path $PSScriptRoot 'Dockerfile.linux') -t $image $PSScriptRoot
if ($LASTEXITCODE) { throw 'Failed to build Linux builder Docker image.' }

$singleDir = Join-Path $root 'dist/single'
New-Item -ItemType Directory -Force $singleDir | Out-Null

# Use named Docker volumes for Cargo registry/git cache and Linux target dir so builds are fast
# and never collide with Windows target/ artifacts.
$cmd = @'
set -euo pipefail
export OTAKU_BUNDLE_JAR=/src/bridge/dist/otaku-bridge.jar
export OTAKU_BUNDLE_RUNTIME=/opt/bundle/linux-runtime.tar.gz
export CARGO_TARGET_DIR=/cache/target
cargo build --release --features bundle
cp /cache/target/release/otaku-tracker /out/otaku-tracker
chmod +x /out/otaku-tracker
ls -lh /out/otaku-tracker
ldd /out/otaku-tracker
'@ -replace "`r`n", "`n"

docker run --rm `
    -v "${root}:/src:ro" `
    -v "${singleDir}:/out" `
    -v "otaku-tracker-linux-cargo-registry:/usr/local/cargo/registry" `
    -v "otaku-tracker-linux-cargo-git:/usr/local/cargo/git" `
    -v "otaku-tracker-linux-target:/cache/target" `
    $image bash -c $cmd

if ($LASTEXITCODE) { throw 'The Linux single binary did not build.' }
Write-Host "Done (Linux single binary): $(Join-Path $singleDir 'otaku-tracker')"
