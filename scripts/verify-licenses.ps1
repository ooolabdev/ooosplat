[CmdletBinding()]
param()

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$workspace = Split-Path -Parent $PSScriptRoot

function Resolve-WorkspacePath {
    param([Parameter(Mandatory = $true)][string]$RelativePath)

    Join-Path $workspace ($RelativePath -replace "/", [IO.Path]::DirectorySeparatorChar)
}

function Read-Utf8Text {
    param([Parameter(Mandatory = $true)][string]$RelativePath)

    Get-Content -LiteralPath (Resolve-WorkspacePath $RelativePath) -Raw -Encoding UTF8
}

function Assert-True {
    param(
        [Parameter(Mandatory = $true)][bool]$Condition,
        [Parameter(Mandatory = $true)][string]$Message
    )

    if (-not $Condition) {
        throw $Message
    }
}

function Assert-Contains {
    param(
        [Parameter(Mandatory = $true)][string]$Text,
        [Parameter(Mandatory = $true)][string]$Expected,
        [Parameter(Mandatory = $true)][string]$Context
    )

    Assert-True ($Text.Contains($Expected)) "$Context is missing '$Expected'."
}

function Get-NormalizedSha256 {
    param([Parameter(Mandatory = $true)][string]$Text)

    $normalized = $Text.Replace("`r`n", "`n").Replace("`r", "`n").TrimEnd("`n")
    $bytes = [Text.Encoding]::UTF8.GetBytes($normalized)
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        return ([BitConverter]::ToString($sha.ComputeHash($bytes))).Replace("-", "")
    } finally {
        $sha.Dispose()
    }
}

$requiredFiles = @(
    "LICENSE",
    "NOTICE",
    "TRADEMARK_POLICY.md",
    "GENERATED_OUTPUTS.md",
    "licenses/THIRD_PARTY_NOTICES.txt",
    "licenses/FFmpeg-LGPL-2.1.txt",
    "licenses/FFmpeg-LGPL-3.0.txt",
    "licenses/FFmpeg-GPL-3.0.txt",
    "licenses/COLMAP-LICENSE.txt",
    "licenses/NVIDIA-CUDA-Runtime.txt",
    "licenses/Brush-LICENSE.txt",
    "licenses/PlayCanvas-MIT.txt",
    "licenses/Mediabunny-MPL-2.0.txt",
    "engines/manifest.json",
    "engines/inference-runtime.json",
    "engines/manifest.linux.json",
    "engines/manifest.macos.json"
)

foreach ($relativePath in $requiredFiles) {
    Assert-True (Test-Path -LiteralPath (Resolve-WorkspacePath $relativePath) -PathType Leaf) "Required license file is missing: $relativePath"
}

$apacheText = Read-Utf8Text "LICENSE"
$expectedApacheSha256 = "58D1E17FFE5109A7AE296CAAFCADFDBE6A7D176F0BC4AB01E12A689B0499D8BD"
Assert-True ((Get-NormalizedSha256 $apacheText) -eq $expectedApacheSha256) "LICENSE is not the unmodified Apache License 2.0 text."

$package = (Read-Utf8Text "package.json") | ConvertFrom-Json
Assert-True ($package.license -eq "Apache-2.0") "package.json must declare Apache-2.0."
Assert-True ($package.author -eq "ooolabdev") "package.json must identify ooolabdev as author."
Assert-True ($package.repository.url -eq "git+https://github.com/ooolabdev/ooosplat.git") "package.json repository URL is incorrect."

$cargo = Read-Utf8Text "src-tauri/Cargo.toml"
Assert-True ([regex]::IsMatch($cargo, '(?m)^license\s*=\s*"Apache-2\.0"\s*$')) "Cargo.toml must declare Apache-2.0."
Assert-True ([regex]::IsMatch($cargo, '(?m)^authors\s*=\s*\["ooolabdev"\]\s*$')) "Cargo.toml must identify ooolabdev as author."
Assert-True ([regex]::IsMatch($cargo, '(?m)^repository\s*=\s*"https://github\.com/ooolabdev/ooosplat"\s*$')) "Cargo.toml repository URL is incorrect."

$tauri = (Read-Utf8Text "src-tauri/tauri.conf.json") | ConvertFrom-Json
Assert-True ($tauri.bundle.license -eq "Apache-2.0") "Tauri bundle license must be Apache-2.0."
Assert-True ($tauri.bundle.licenseFile -eq "../LICENSE") "Tauri bundle licenseFile must point to ../LICENSE."
$resourceNames = @($tauri.bundle.resources.PSObject.Properties.Name)
foreach ($resource in "../LICENSE", "../NOTICE", "../TRADEMARK_POLICY.md", "../GENERATED_OUTPUTS.md", "../licenses/THIRD_PARTY_NOTICES.txt", "../licenses/FFmpeg-LGPL-2.1.txt", "../licenses/COLMAP-LICENSE.txt", "../licenses/NVIDIA-CUDA-Runtime.txt", "../licenses/Brush-LICENSE.txt", "../licenses/PlayCanvas-MIT.txt", "../licenses/Mediabunny-MPL-2.0.txt", "../engines/inference/") {
    Assert-True ($resourceNames -contains $resource) "Tauri resources are missing $resource."
}

$tauriWindows = (Read-Utf8Text "src-tauri/tauri.windows.conf.json") | ConvertFrom-Json
$windowsResources = @($tauriWindows.bundle.resources.PSObject.Properties.Name)
foreach ($resource in "../engines/manifest.json", "../engines/ffmpeg/", "../engines/colmap/", "../engines/brush/") {
    Assert-True ($windowsResources -contains $resource) "Windows Tauri resources are missing $resource."
}
$tauriLinux = (Read-Utf8Text "src-tauri/tauri.linux.conf.json") | ConvertFrom-Json
Assert-True ($tauriLinux.bundle.active -eq $true) "Linux Tauri bundling must be enabled."
Assert-True (@($tauriLinux.bundle.targets) -contains "deb") "Linux Tauri targets must include deb."
$linuxResources = @($tauriLinux.bundle.resources.PSObject.Properties.Name)
foreach ($resource in "../engines/manifest.linux.json", "../engines/linux/brush/brush_app") {
    Assert-True ($linuxResources -contains $resource) "Linux Tauri resources are missing $resource."
}
foreach ($dependency in "ffmpeg") {
    Assert-True (@($tauriLinux.bundle.linux.deb.depends) -contains $dependency) "Linux DEB dependencies are missing $dependency."
}
Assert-True (-not (@($tauriLinux.bundle.linux.deb.depends) -contains 'colmap')) 'Linux must not depend on unpinned system COLMAP.'
$tauriMacos = (Read-Utf8Text "src-tauri/tauri.macos.conf.json") | ConvertFrom-Json
Assert-True ($tauriMacos.bundle.macOS.minimumSystemVersion -eq "15.0") "macOS bundle must target macOS 15.0."
$macosResources = @($tauriMacos.bundle.resources.PSObject.Properties.Name)
foreach ($resource in "../engines/manifest.macos.json", "../engines/macos/arm64/bin/", "../engines/macos/arm64/lib/", "../engines/macos/arm64/licenses/", "../engines/macos/arm64/SHA256SUMS", "../engines/macos/arm64/BUILD-INFO.json", "../engines/macos/arm64/BUNDLED-COMPONENTS.json", "../engines/macos/arm64/colmap/") {
    Assert-True ($macosResources -contains $resource) "macOS Tauri resources are missing $resource."
}

$manifest = (Read-Utf8Text "engines/manifest.json") | ConvertFrom-Json
Assert-True ($manifest.schemaVersion -ge 2) "Engine manifest schemaVersion must include license mappings."
Assert-True ($manifest.engines.Count -eq 3) "License verification expects exactly the three direct native engines."

$expectedEngines = @{
    "FFmpeg / FFprobe" = @{
        License = "LGPL-3.0-or-later"
        File = "licenses/FFmpeg-LGPL-3.0.txt"
        AdditionalFiles = @("licenses/FFmpeg-GPL-3.0.txt")
    }
    "COLMAP" = @{
        License = "BSD-3-Clause"
        File = "licenses/COLMAP-LICENSE.txt"
    }
    "Brush" = @{
        License = "Apache-2.0"
        File = "licenses/Brush-LICENSE.txt"
    }
}

$thirdParty = Read-Utf8Text "licenses/THIRD_PARTY_NOTICES.txt"
$inferenceLock = (Read-Utf8Text "engines/inference-runtime.json") | ConvertFrom-Json
Assert-True ($inferenceLock.model.originalWeights.license -eq "MIT") "MoGe-2 original model license must be recorded."
foreach ($marker in "MoGe-2", "ONNX Runtime 1.24.4", "WebGPU EP 0.6.0", "engines/inference-runtime.json", "engines/inference/bundle/licenses/") {
    Assert-Contains $thirdParty $marker "THIRD_PARTY_NOTICES.txt"
}
Assert-True (-not $thirdParty.Contains("OOOSplat 0.2.0")) "Third-party notices still contain the obsolete 0.2.0 heading."
Assert-True (-not (Test-Path -LiteralPath (Resolve-WorkspacePath "licenses/FFmpeg-LICENSE.txt"))) "The obsolete LGPLv3 FFmpeg-LICENSE.txt file must not exist."

foreach ($engine in $manifest.engines) {
    Assert-True ($expectedEngines.ContainsKey($engine.name)) "Unexpected direct engine in manifest: $($engine.name)"
    $expected = $expectedEngines[$engine.name]
    Assert-True ($engine.license.StartsWith($expected.License)) "$($engine.name) license identifier does not match $($expected.License)."
    $expectedFiles = @($expected.File)
    if ($expected.ContainsKey('AdditionalFiles')) { $expectedFiles += @($expected.AdditionalFiles) }
    Assert-True (@($engine.licenseFiles).Count -eq $expectedFiles.Count) "$($engine.name) license file count is incorrect."
    foreach ($file in $expectedFiles) {
        Assert-True ($engine.licenseFiles -contains $file) "$($engine.name) license file mapping is incorrect."
        Assert-True (Test-Path -LiteralPath (Resolve-WorkspacePath $file) -PathType Leaf) "$($engine.name) mapped license file is missing."
        Assert-Contains $thirdParty $file "THIRD_PARTY_NOTICES.txt"
    }
    Assert-Contains $thirdParty $engine.name "THIRD_PARTY_NOTICES.txt"
    Assert-Contains $thirdParty $expected.License "THIRD_PARTY_NOTICES.txt"
    Assert-Contains $thirdParty $expected.File "THIRD_PARTY_NOTICES.txt"
}

$windowsFfmpeg = @($manifest.engines | Where-Object { $_.name -eq "FFmpeg / FFprobe" })
Assert-True ($windowsFfmpeg.Count -eq 1) "Windows FFmpeg manifest entry is missing or duplicated."
Assert-True (-not $windowsFfmpeg[0].sourceUrl.Contains("/latest/")) "Windows FFmpeg source URL must reference an immutable release asset, not /latest/."
Assert-Contains $thirdParty $windowsFfmpeg[0].actualVersion "THIRD_PARTY_NOTICES.txt"
Assert-Contains $thirdParty $windowsFfmpeg[0].sourceUrl "THIRD_PARTY_NOTICES.txt"

$linuxManifest = (Read-Utf8Text "engines/manifest.linux.json") | ConvertFrom-Json
Assert-True ($linuxManifest.schemaVersion -ge 2) "Linux engine manifest schemaVersion must include license mappings."
Assert-True ($linuxManifest.brush.version -eq "1.1.0") "Linux Brush version is incorrect."
Assert-True ($linuxManifest.brush.sourceUrl -eq "https://github.com/ooolabdev/OOOBrush/releases/download/ooo-v1.1.0/OOOBrush-x86_64-unknown-linux-gnu.tar.gz") "Linux Brush release archive is incorrect."
Assert-True ($linuxManifest.brush.license -eq "Apache-2.0") "Linux Brush license identifier is incorrect."
Assert-True (@($linuxManifest.brush.licenseFiles).Count -eq 1) "Linux Brush must map to one direct license file."
Assert-True ($linuxManifest.brush.licenseFiles[0] -eq "licenses/Brush-LICENSE.txt") "Linux Brush license file mapping is incorrect."
foreach ($marker in "Ubuntu 24.04 Alpha, Linux x86_64 release archive", "OOOBrush-x86_64-unknown-linux-gnu.tar.gz", "engines/manifest.linux.json") {
    Assert-Contains $thirdParty $marker "THIRD_PARTY_NOTICES.txt"
}

$macosManifest = (Read-Utf8Text "engines/manifest.macos.json") | ConvertFrom-Json
Assert-True ($macosManifest.schemaVersion -ge 1) "macOS engine manifest schemaVersion is missing."
Assert-True ($macosManifest.platform -eq "macos") "macOS engine manifest platform is incorrect."
Assert-True ($macosManifest.architecture -eq "arm64") "macOS engine manifest must be Apple arm64 only."
Assert-True ($macosManifest.minimumSystemVersion -eq "15.0") "macOS engine manifest must target macOS 15.0."
Assert-True ($macosManifest.buildEnvironment.homebrewCoreCommit -match '^[A-F0-9]{40}$') "macOS Homebrew/core build commit is not pinned."
Assert-True ($macosManifest.buildEnvironment.runner -eq "macos-15") "macOS engine runner must be pinned to macos-15."
Assert-True ($macosManifest.buildEnvironment.usePinnedHomebrewBottles -eq $true) "macOS build dependencies must use pinned Homebrew bottles."
Assert-True ($macosManifest.engines.Count -eq 3) "macOS manifest must contain the three direct engines."
foreach ($engine in $macosManifest.engines) {
    Assert-True ($expectedEngines.ContainsKey($engine.name)) "Unexpected macOS engine: $($engine.name)"
    $expected = $expectedEngines[$engine.name]
    if ($engine.name -eq 'FFmpeg / FFprobe') {
        $expected = @{ License = 'LGPL-2.1-or-later'; File = 'licenses/FFmpeg-LGPL-2.1.txt' }
    }
    Assert-True ($engine.license -eq $expected.License) "$($engine.name) macOS license identifier is incorrect."
    Assert-True (@($engine.licenseFiles).Count -eq 1 -and $engine.licenseFiles[0] -eq $expected.File) "$($engine.name) macOS license mapping is incorrect."
    Assert-True ($engine.sourceSha256 -match '^[A-F0-9]{64}$') "$($engine.name) macOS source SHA-256 is invalid."
}
foreach ($marker in "macOS 15+ Apple Silicon arm64", "ffmpeg-8.1.2.tar.xz", "COLMAP 4.2.1 macOS arm64 CPU CLI-only", "OOOBrush-aarch64-apple-darwin.tar.gz", "engines/manifest.macos.json") {
    Assert-Contains $thirdParty $marker "THIRD_PARTY_NOTICES.txt"
}

& node (Join-Path $PSScriptRoot 'verify-licenses.mjs')
Assert-True ($LASTEXITCODE -eq 0) 'Pinned OOOBrush platform identities, binary hashes and license mappings must pass the shared checks.'

foreach ($component in "PlayCanvas Engine", "PlayCanvas React", "PlayCanvas splat-transform", "SuperSplat selection workflow (adapted algorithm)") {
    Assert-Contains $thirdParty $component "THIRD_PARTY_NOTICES.txt"
}
Assert-Contains $thirdParty "licenses/PlayCanvas-MIT.txt" "THIRD_PARTY_NOTICES.txt"
$playCanvasLicense = Read-Utf8Text "licenses/PlayCanvas-MIT.txt"
Assert-Contains $playCanvasLicense "MIT License" "PlayCanvas license"
Assert-Contains $playCanvasLicense "Copyright (c) 2011-2026 PlayCanvas Ltd." "PlayCanvas license"

foreach ($term in "Mediabunny", "1.52.3", "MPL-2.0", "licenses/Mediabunny-MPL-2.0.txt", "https://github.com/Vanilagy/mediabunny/tree/v1.52.3") {
    Assert-Contains $thirdParty $term "THIRD_PARTY_NOTICES.txt"
}
$mediabunnyLicense = Read-Utf8Text "licenses/Mediabunny-MPL-2.0.txt"
Assert-Contains $mediabunnyLicense "Mozilla Public License Version 2.0" "Mediabunny license"
Assert-Contains $mediabunnyLicense "2. License Grants and Conditions" "Mediabunny license"

foreach ($term in "image crate", "0.25.10", "MIT OR Apache-2.0", "https://github.com/image-rs/image/tree/v0.25.10") {
    Assert-Contains $thirdParty $term "THIRD_PARTY_NOTICES.txt"
}
$cargoToml = Read-Utf8Text "src-tauri/Cargo.toml"
Assert-Contains $cargoToml 'image = { version = "0.25"' "Cargo.toml"

foreach ($term in "Tauri single-instance plugin", "2.4.5", "Apache License 2.0 OR MIT License", "https://crates.io/crates/tauri-plugin-single-instance/2.4.5") {
    Assert-Contains $thirdParty $term "THIRD_PARTY_NOTICES.txt"
}
Assert-Contains $cargoToml 'tauri-plugin-single-instance = "2"' "Cargo.toml"

$ffmpegLicense = Read-Utf8Text "licenses/FFmpeg-LGPL-2.1.txt"
Assert-Contains $ffmpegLicense "GNU LESSER GENERAL PUBLIC LICENSE" "FFmpeg license"
Assert-Contains $ffmpegLicense "Version 2.1, February 1999" "FFmpeg license"
Assert-True (-not $ffmpegLicense.Contains("Version 3, 29 June 2007")) "FFmpeg license still contains the LGPLv3 text."
$windowsFfmpegLicense = Read-Utf8Text "licenses/FFmpeg-LGPL-3.0.txt"
Assert-Contains $windowsFfmpegLicense "Version 3, 29 June 2007" "Windows FFmpeg license"
Assert-Contains (Read-Utf8Text "licenses/FFmpeg-GPL-3.0.txt") "GNU GENERAL PUBLIC LICENSE" "Windows FFmpeg incorporated terms"

$colmapLicense = Read-Utf8Text "licenses/COLMAP-LICENSE.txt"
Assert-Contains $colmapLicense "ETH Zurich and UNC Chapel Hill" "COLMAP license"
Assert-Contains $colmapLicense "Redistributions of source code" "COLMAP license"
Assert-Contains $colmapLicense "Redistributions in binary form" "COLMAP license"
Assert-Contains $colmapLicense "Neither the name" "COLMAP license"

$notice = Read-Utf8Text "NOTICE"
Assert-Contains $notice "Copyright 2026 ooolabdev" "NOTICE"
Assert-Contains $notice "licenses/THIRD_PARTY_NOTICES.txt" "NOTICE"
Assert-Contains $notice "TRADEMARK_POLICY.md" "NOTICE"

$trademark = Read-Utf8Text "TRADEMARK_POLICY.md"
Assert-Contains $trademark "does not grant a license to use the OOOSplat Marks" "Trademark policy"
Assert-Contains $trademark "https://github.com/ooolabdev/ooosplat/issues" "Trademark policy"

$outputs = Read-Utf8Text "GENERATED_OUTPUTS.md"
foreach ($term in "final.ply", "Apache License 2.0", "General Public License (GPL)", "Lesser General Public License (LGPL)", "does not assign copyright ownership") {
    Assert-Contains $outputs $term "Generated outputs policy"
}

Write-Host "Verified OOOSplat license metadata, Windows/Linux/macOS engine notices, PlayCanvas preview notices, and Mediabunny video export notices."
