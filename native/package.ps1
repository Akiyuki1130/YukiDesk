# Windows PowerShell 5.1 or PowerShell 7. Run from any directory.
# .\package.ps1 [-Arch x64|arm64] [-Compiler <path to ISCC.exe>] [-PortableOnly]
[CmdletBinding()]
param(
    [ValidateSet('x64', 'arm64')]
    [string] $Arch = 'x64',
    [string] $Compiler = $env:ISCC,
    [switch] $PortableOnly
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if (-not $PortableOnly) {
    if (-not $Compiler) {
        $command = Get-Command ISCC.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($command) { $Compiler = $command.Source }
        foreach ($root in @("$env:LOCALAPPDATA\Programs", $env:ProgramFiles, [Environment]::GetFolderPath('ProgramFilesX86'))) {
            if ($Compiler -or -not $root) { continue }
            $candidate = Join-Path $root 'Inno Setup 6\ISCC.exe'
            if (Test-Path -LiteralPath $candidate -PathType Leaf) { $Compiler = $candidate }
        }
        if (-not $Compiler) {
            $repoRootProbe = Split-Path $PSScriptRoot -Parent
            $localTools = Join-Path $repoRootProbe '.local-tools'
            if (Test-Path -LiteralPath $localTools -PathType Container) {
                $hit = Get-ChildItem -LiteralPath $localTools -Directory -Filter 'inno-*' -ErrorAction SilentlyContinue |
                    ForEach-Object { Join-Path $_.FullName 'ISCC.exe' } |
                    Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
                    Select-Object -First 1
                if ($hit) { $Compiler = $hit }
            }
        }
    }
    if (-not $Compiler) { throw 'Install Inno Setup 6, specify -Compiler <path to ISCC.exe>, or pass -PortableOnly.' }
    $Compiler = (Resolve-Path -LiteralPath $Compiler).ProviderPath
}
$Arch = $Arch.ToLowerInvariant()
Push-Location -LiteralPath $PSScriptRoot
try {
    $hostLine = rustc -vV | Where-Object { $_ -like 'host:*' }
    if ($LASTEXITCODE -ne 0 -or $hostLine -notmatch '^host: (.+-pc-windows-.+)$') {
        throw 'A Windows Rust toolchain is required.'
    }
    $triple = $Matches[1]
    $target = @()
    if ($Arch -eq 'arm64' -and $triple -notlike 'aarch64-*') {
        $target = @('--target', 'aarch64-pc-windows-msvc')
    } elseif ($Arch -eq 'x64' -and $triple -notlike 'x86_64-*') {
        $target = @('--target', 'x86_64-pc-windows-msvc')
    }

    # Run tests on the host and take the exact executable reported by Cargo.
    cargo test --locked
    if ($LASTEXITCODE -ne 0) { throw 'Tests failed.' }
    $result = @(cargo build --release --locked --bin YukiDesk @target --message-format=json-render-diagnostics)
    if ($LASTEXITCODE -ne 0) { throw 'Release build failed.' }
    $binary = @(foreach ($line in $result) {
        $message = $line | ConvertFrom-Json
        if ($message.reason -eq 'compiler-artifact' -and $message.target.name -eq 'YukiDesk' -and $message.executable) {
            $message.executable
        }
    })
    if ($binary.Count -ne 1) { throw 'Could not identify a unique YukiDesk executable.' }
    $file = Get-Item -LiteralPath $binary[0]
    $version = $file.VersionInfo.FileVersion
    if ($version -notmatch '^\d+\.\d+\.\d+\.0$') {
        throw 'No valid four-part version in the executable.'
    }
    $reader = [IO.BinaryReader]::new($file.OpenRead())
    try {
        $reader.BaseStream.Position = 0x3c
        $reader.BaseStream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x4550) { throw 'Invalid executable header.' }
        $machine = $reader.ReadUInt16()
        if (($Arch -eq 'x64' -and $machine -ne 0x8664) -or ($Arch -eq 'arm64' -and $machine -ne 0xaa64)) {
            throw "Wrong CPU architecture for $Arch."
        }
    } finally { $reader.Dispose() }

    $releaseVersion = ([Version] $version).ToString(3)
    $installersDir = Join-Path $PSScriptRoot 'installers'
    if (-not (Test-Path -LiteralPath $installersDir)) {
        New-Item -ItemType Directory -Path $installersDir | Out-Null
    }
    # 可选代码签名钩子：一旦配置了 SIGNTOOL 或 SIGN_CERT_SHA1，必须两者齐全且路径有效，避免静默产出未签名包
    $doSign = $false
    if ($env:SIGNTOOL -or $env:SIGN_CERT_SHA1) {
        if (-not $env:SIGNTOOL -or -not $env:SIGN_CERT_SHA1) {
            throw 'SIGNTOOL and SIGN_CERT_SHA1 must both be set for code signing.'
        }
        if (-not (Test-Path -LiteralPath $env:SIGNTOOL -PathType Leaf)) {
            throw "SIGNTOOL executable not found: $env:SIGNTOOL"
        }
        $doSign = $true
    }
    if ($doSign) {
        & $env:SIGNTOOL sign /sha1 $env:SIGN_CERT_SHA1 /fd SHA256 /tr https://timestamp.digicert.com /td SHA256 $file.FullName
        if ($LASTEXITCODE -ne 0) { throw 'Code signing binary failed.' }
    }
    $sums = @()
    if (-not $PortableOnly) {
        & $Compiler /Qp "/DARCH=$Arch" "/DAppExe=$($file.FullName)" "/DReleaseVersion=$releaseVersion" 'installer.iss'
        if ($LASTEXITCODE -ne 0) { throw 'Installer build failed.' }
        $name = "YukiDesk-Setup-$Arch-$releaseVersion.exe"
        $path = Join-Path $installersDir $name
        if ($doSign) {
            & $env:SIGNTOOL sign /sha1 $env:SIGN_CERT_SHA1 /fd SHA256 /tr https://timestamp.digicert.com /td SHA256 $path
            if ($LASTEXITCODE -ne 0) { throw 'Code signing installer failed.' }
        }
        $sum = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
        $sums += "$sum  $name"
    }
    # 同步产出免安装绿色便携版压缩包（含 portable 标记与完整 Licenses/ 开源与 LGPL 合规声明）
    $portableStage = Join-Path $installersDir "portable-$Arch-$releaseVersion"
    if (Test-Path -LiteralPath $portableStage) { Remove-Item -Recurse -Force $portableStage }
    New-Item -ItemType Directory -Path $portableStage | Out-Null
    Copy-Item -LiteralPath $file.FullName -Destination (Join-Path $portableStage 'YukiDesk.exe')
    Set-Content -Encoding Ascii -LiteralPath (Join-Path $portableStage 'portable') -Value 'YukiDesk Portable Mode'
    $licensesDest = Join-Path $portableStage 'Licenses'
    New-Item -ItemType Directory -Path $licensesDest -Force | Out-Null
    $repoRoot = Split-Path $PSScriptRoot -Parent
    $licensesSrc = Join-Path $repoRoot 'Licenses'
    if (Test-Path -LiteralPath $licensesSrc -PathType Container) {
        Get-ChildItem -LiteralPath $licensesSrc | Copy-Item -Recurse -Force -Destination $licensesDest
    }
    foreach ($lic in @(
        (Join-Path $PSScriptRoot 'THIRD-PARTY.txt'),
        (Join-Path $PSScriptRoot 'LGPL-2.1.txt'),
        (Join-Path $repoRoot 'Assets\Search\Unihan-LICENSE.txt')
    )) {
        if (-not (Test-Path -LiteralPath $lic -PathType Leaf)) {
            throw "Required license file missing: $lic"
        }
        Copy-Item -LiteralPath $lic -Destination $licensesDest -Force
    }
    $noticeSrc = Join-Path (Split-Path $PSScriptRoot -Parent) 'THIRD-PARTY-NOTICES.txt'
    if (Test-Path -LiteralPath $noticeSrc -PathType Leaf) {
        Copy-Item -LiteralPath $noticeSrc -Destination (Join-Path $portableStage 'THIRD-PARTY-NOTICES.txt')
    }
    $portableZip = Join-Path $installersDir "YukiDesk-Portable-$Arch-$releaseVersion.zip"
    if (Test-Path -LiteralPath $portableZip) { Remove-Item -Force $portableZip }
    Compress-Archive -Path (Join-Path $portableStage '*') -DestinationPath $portableZip -CompressionLevel Optimal
    Remove-Item -Recurse -Force $portableStage
    $pSum = (Get-FileHash -LiteralPath $portableZip -Algorithm SHA256).Hash.ToLowerInvariant()
    $sums += "$pSum  YukiDesk-Portable-$Arch-$releaseVersion.zip"
    $manifest = Join-Path $installersDir "SHA256SUMS-$releaseVersion-$Arch.txt"
    Set-Content -Encoding Ascii -LiteralPath $manifest -Value $sums
    foreach ($line in $sums) { Write-Output $line }
    Write-Output "Manifest: $manifest"
} finally {
    Pop-Location
}
