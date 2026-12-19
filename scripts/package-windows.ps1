param(
  [switch]$SkipInstaller,
  [switch]$SkipTests
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
$RepoRoot = Split-Path -Parent $PSScriptRoot
$DistDir = Join-Path $RepoRoot "dist"
$PortableStage = Join-Path $DistDir "IntClip-portable-windows-x64"
$PortableZip = Join-Path $DistDir "IntClip-portable-windows-x64.zip"
$DesktopCrate = Join-Path $RepoRoot "crates\intclip-desktop"
$BinStage = Join-Path $DesktopCrate "bin"
$SidecarPath = Join-Path $BinStage "intclip-engine-x86_64-pc-windows-msvc.exe"

Write-Host "==> Building release binaries..."
Push-Location $RepoRoot
try {
  if (-not $SkipTests) {
    cargo test --workspace --offline
    if ($LASTEXITCODE -ne 0) { throw "Workspace tests failed." }
  }

  cargo build --release -p intclip-engine
  if ($LASTEXITCODE -ne 0) { throw "Failed building intclip-engine (release)." }

  cargo build --release --manifest-path (Join-Path $DesktopCrate "Cargo.toml")
  if ($LASTEXITCODE -ne 0) { throw "Failed building intclip-desktop (release)." }
} finally {
  Pop-Location
}

$EngineExe = Join-Path $RepoRoot "target\release\intclip-engine.exe"
$DesktopExe = Join-Path $DesktopCrate "target\release\intclip-desktop.exe"
if (-not (Test-Path $EngineExe)) { throw "Missing $EngineExe" }
if (-not (Test-Path $DesktopExe)) { throw "Missing $DesktopExe" }

Write-Host "==> Packaging portable ZIP: $PortableZip"
if (Test-Path $PortableStage) { Remove-Item -Recurse -Force $PortableStage }
if (Test-Path $PortableZip) { Remove-Item -Force $PortableZip }
New-Item -ItemType Directory -Force -Path $PortableStage | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $PortableStage "data") | Out-Null

Copy-Item $DesktopExe (Join-Path $PortableStage "intclip-desktop.exe")
Copy-Item $EngineExe (Join-Path $PortableStage "intclip-engine.exe")
Set-Content -Path (Join-Path $PortableStage "portable.flag") -Value "IntClip portable mode marker. Delete this file only if you want to store data in %APPDATA%\IntClip." -Encoding UTF8

$PortableReadme = @"
IntClip Portable (Windows x64)
==============================

- Run intclip-desktop.exe to launch IntClip.
- Portable mode is active because portable.flag / data\ is present next to the executable.
- Job metadata, engine logs, settings, and yt-dlp.exe are stored in .\data\.
- Default downloads are saved in .\downloads\ (can be changed in Settings -> Downloads).
- If .\data\ is not writable (for example inside Program Files), IntClip falls back to %APPDATA%\IntClip and shows a notice in Settings.
- FFmpeg: Install directly in-app via Settings -> Engine & Tools (stored in .\data\bin\), or provide ffmpeg.exe on PATH / set FFMPEG_PATH.
"@
Set-Content -Path (Join-Path $PortableStage "README-PORTABLE.txt") -Value $PortableReadme -Encoding UTF8

if (Test-Path (Join-Path $RepoRoot "LICENSE")) {
  Copy-Item (Join-Path $RepoRoot "LICENSE") (Join-Path $PortableStage "LICENSE.txt")
}

Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::CreateFromDirectory($PortableStage, $PortableZip, [System.IO.Compression.CompressionLevel]::Optimal, $false)
Write-Host "    Created $PortableZip"

$ExtensionDir = Join-Path $RepoRoot "extension"
$ExtensionZip = Join-Path $DistDir "IntClip-extension.zip"
if (Test-Path $ExtensionZip) { Remove-Item -Force $ExtensionZip }
if (Test-Path $ExtensionDir) {
  [System.IO.Compression.ZipFile]::CreateFromDirectory($ExtensionDir, $ExtensionZip, [System.IO.Compression.CompressionLevel]::Optimal, $false)
  Write-Host "    Created $ExtensionZip"
}

if (-not $SkipInstaller) {
  $hasTauriCli = $false
  try {
    cargo tauri --version 2>$null | Out-Null
    if ($LASTEXITCODE -eq 0) { $hasTauriCli = $true }
  } catch { $hasTauriCli = $false }

  if ($hasTauriCli) {
    Write-Host "==> Building NSIS per-user installer..."
    New-Item -ItemType Directory -Force -Path $BinStage | Out-Null
    Copy-Item $EngineExe $SidecarPath -Force
    Push-Location $DesktopCrate
    try {
      cargo tauri build --bundles nsis --config (Join-Path $DesktopCrate "tauri.bundle.conf.json")
      if ($LASTEXITCODE -ne 0) { throw "NSIS installer build failed." }
    } finally {
      Pop-Location
    }
    $NsisDir = Join-Path $DesktopCrate "target\release\bundle\nsis"
    if (Test-Path $NsisDir) {
      Get-ChildItem -Path $NsisDir -Filter "*.exe" -File | ForEach-Object {
        Copy-Item $_.FullName (Join-Path $DistDir $_.Name) -Force
        Write-Host "    Copied installer $($_.Name)"
      }
    }
  } else {
    Write-Host "==> Skipping NSIS installer (cargo-tauri not installed; run: cargo install tauri-cli --version ^2)"
  }
}

$ChecksumsPath = Join-Path $DistDir "SHA256SUMS.txt"
$Artifacts = Get-ChildItem -Path $DistDir -File | Where-Object { $_.Extension -in ".zip", ".exe" } | Sort-Object Name
$sha256 = [System.Security.Cryptography.SHA256]::Create()
try {
  $Lines = foreach ($item in $Artifacts) {
    $stream = [System.IO.File]::OpenRead($item.FullName)
    try {
      $hashBytes = $sha256.ComputeHash($stream)
    } finally {
      $stream.Dispose()
    }
    $hash = ([System.BitConverter]::ToString($hashBytes) -replace "-", "").ToLowerInvariant()
    "$hash  $($item.Name)"
  }
} finally {
  $sha256.Dispose()
}
Set-Content -Path $ChecksumsPath -Value $Lines -Encoding UTF8
Write-Host "    Created $ChecksumsPath"
