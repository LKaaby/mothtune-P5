# Builds Mothtune on Windows: release\Mothtune-<version>-portable.exe
#
# Run it by double-clicking build-windows.bat (or: powershell -ExecutionPolicy Bypass -File build-windows.ps1).
#
# What it does:
#   1. installs, if missing, MSYS2 (for Rust, FFmpeg and TagLib) and Node.js, using winget
#   2. installs the MSYS2 packages it needs (UCRT64: rust, ffmpeg, taglib, pkgconf, gcc)
#   3. builds the audio engine and collects the DLLs it needs
#   4. builds the interface and packages the portable .exe
# Takes 10-30 minutes the first time and needs about 3 GB of disk space.
$ErrorActionPreference = 'Stop'
$Root = $PSScriptRoot
Set-Location $Root

function Step($t) { Write-Host "`n==> $t" -ForegroundColor Cyan }
function Fail($t) { Write-Host "`n$t" -ForegroundColor Red; exit 1 }
function Refresh-Path {
  $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User')
}

# ---------------------------------------------------------------- 1. tools
$Msys = $env:MSYS2_ROOT
if (-not $Msys) { $Msys = 'C:\msys64' }
if (-not (Test-Path "$Msys\usr\bin\bash.exe")) {
  Step 'Installing MSYS2'
  if (-not (Get-Command winget -ErrorAction SilentlyContinue)) { Fail 'winget is not available. Install MSYS2 from https://www.msys2.org and run this script again.' }
  winget install --id MSYS2.MSYS2 -e --accept-source-agreements --accept-package-agreements
  if (-not (Test-Path "$Msys\usr\bin\bash.exe")) { Fail "MSYS2 was not found in $Msys. If you installed it elsewhere, set MSYS2_ROOT to that folder." }
}
if (-not (Get-Command npm -ErrorAction SilentlyContinue)) {
  Step 'Installing Node.js'
  winget install --id OpenJS.NodeJS.LTS -e --accept-source-agreements --accept-package-agreements
  Refresh-Path
  if (-not (Get-Command npm -ErrorAction SilentlyContinue)) { Fail 'Node.js was installed, but npm is not found yet. Close this window and run the script again.' }
}

$Bash = "$Msys\usr\bin\bash.exe"
function Msys($cmd) {
  $env:MSYSTEM = 'UCRT64'
  $env:CHERE_INVOKING = '1'
  & $Bash -lc $cmd
  if ($LASTEXITCODE -ne 0) { Fail "Command failed in MSYS2: $cmd" }
}

# ---------------------------------------------------------------- 2. libraries
Step 'Installing Rust, FFmpeg and TagLib (MSYS2 UCRT64)'
Msys 'pacman -Sy --needed --noconfirm mingw-w64-ucrt-x86_64-rust mingw-w64-ucrt-x86_64-ffmpeg mingw-w64-ucrt-x86_64-taglib mingw-w64-ucrt-x86_64-pkgconf mingw-w64-ucrt-x86_64-gcc'

# ---------------------------------------------------------------- 3. engine
Step 'Building the audio engine (takes a few minutes the first time)'
Msys 'export TAGLIB_SHARED=1; cargo build --release --manifest-path engine/Cargo.toml'

Step 'Collecting the engine and its DLLs'
$Stage = Join-Path $Root 'build\win-engine'
if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Force $Stage | Out-Null
Copy-Item 'engine\target\release\mothtune-engine.exe' $Stage
# every DLL the engine loads from MSYS2 (FFmpeg, TagLib, the C++ runtime, …)
Msys "ldd engine/target/release/mothtune-engine.exe | awk '/ucrt64/ {print `$3}' | sort -u | xargs -r -I{} cp {} build/win-engine/"
$dlls = (Get-ChildItem "$Stage\*.dll").Count
Write-Host "   $dlls DLLs copied"
if ($dlls -lt 5) { Fail 'Too few DLLs were found for the engine; the build would not start on other computers.' }

# ---------------------------------------------------------------- 4. app
Step 'Installing JavaScript dependencies'
npm ci --no-audit --no-fund
if ($LASTEXITCODE -ne 0) { Fail 'npm ci failed' }

Step 'Building the interface'
npm run build
if ($LASTEXITCODE -ne 0) { Fail 'Building the interface failed' }

Step 'Packaging the portable .exe'
npx electron-builder --win --x64 --publish never
if ($LASTEXITCODE -ne 0) { Fail 'Packaging failed' }
if (Test-Path 'release\win-unpacked') { Remove-Item -Recurse -Force 'release\win-unpacked' }

$exe = Get-ChildItem 'release\*-portable.exe' | Sort-Object LastWriteTime -Descending | Select-Object -First 1
Write-Host "`nDone: $($exe.FullName)" -ForegroundColor Green
Write-Host 'This single file runs on any 64-bit Windows 10/11 PC; no installation needed.'
Write-Host 'Windows SmartScreen warns the first time because it is not signed: "More info" -> "Run anyway".'
