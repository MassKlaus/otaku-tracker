# Builds the app and its source engine into dist/, ready to run or to copy elsewhere.
#   pwsh scripts/build.ps1            needs Java 17 or newer installed to run
#   pwsh scripts/build.ps1 -Runtime   puts a small Java of its own next to the app
#   pwsh scripts/build.ps1 -Single    embeds the engine and Java into one standalone .exe
param([switch]$Runtime, [switch]$Single)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$dist = Join-Path $root 'dist'
$modules = 'java.base,java.desktop,java.instrument,java.logging,java.management,java.naming,' +
    'java.net.http,java.scripting,java.sql,java.xml,jdk.charsets,jdk.crypto.ec,jdk.unsupported,jdk.zipfs'

function New-MinimalJava([string]$Destination) {
    if (Test-Path $Destination) { Remove-Item -Recurse -Force $Destination }
    $javaHome = (java -XshowSettings:properties -version 2>&1 | Select-String 'java\.home = (.+)').Matches[0].Groups[1].Value
    & (Join-Path $javaHome 'bin/jlink') --add-modules $modules --strip-debug --no-header-files --no-man-pages --compress zip-6 --output $Destination
    if ($LASTEXITCODE) { throw 'The Java runtime could not be made.' }
}

Push-Location (Join-Path $root 'bridge')
try {
    gradle shadowJar --console=plain -q
    if ($LASTEXITCODE) { throw 'The source engine did not build.' }
} finally { Pop-Location }

$jar = Join-Path $root 'bridge/dist/otaku-bridge.jar'

if ($Single) {
    $stage = Join-Path $root 'target/bundle'
    New-Item -ItemType Directory -Force $stage | Out-Null
    $javaDir = Join-Path $stage 'win-runtime'
    $runtimeArchive = Join-Path $stage 'win-runtime.tar.gz'
    New-MinimalJava $javaDir
    if (Test-Path $runtimeArchive) { Remove-Item -Force $runtimeArchive }
    & tar.exe -czf $runtimeArchive -C $javaDir .
    if ($LASTEXITCODE) { throw 'Could not pack the Java runtime archive.' }

    $prevJar = $env:OTAKU_BUNDLE_JAR
    $prevRuntime = $env:OTAKU_BUNDLE_RUNTIME
    Push-Location $root
    try {
        $env:OTAKU_BUNDLE_JAR = $jar
        $env:OTAKU_BUNDLE_RUNTIME = $runtimeArchive
        cargo build --release --features bundle
        if ($LASTEXITCODE) { throw 'The single-binary app did not build.' }
    } finally {
        $env:OTAKU_BUNDLE_JAR = $prevJar
        $env:OTAKU_BUNDLE_RUNTIME = $prevRuntime
        Pop-Location
    }

    $singleDir = Join-Path $dist 'single'
    New-Item -ItemType Directory -Force $singleDir | Out-Null
    $outExe = Join-Path $singleDir 'otaku-tracker.exe'
    Copy-Item (Join-Path $root 'target/release/otaku-tracker.exe') $outExe
    Write-Host "Done (single binary): $outExe"
    exit 0
}

Push-Location $root
try {
    cargo build --release
    if ($LASTEXITCODE) { throw 'The app did not build.' }
} finally { Pop-Location }

New-Item -ItemType Directory -Force $dist | Out-Null
Copy-Item (Join-Path $root 'target/release/otaku-tracker.exe'), $jar $dist

if ($Runtime) {
    New-MinimalJava (Join-Path $dist 'runtime')
}
Write-Host "Done: $(Join-Path $dist 'otaku-tracker.exe')"
