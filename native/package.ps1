# Windows PowerShell 5.1 or PowerShell 7. Run from any directory.
# .\package.ps1 [-Arch x64|arm64] [-Compiler <path to ISCC.exe>]
[CmdletBinding()]
param(
    [ValidateSet('x64', 'arm64')]
    [string] $Arch = 'x64',
    [string] $Compiler = $env:ISCC
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if (-not $Compiler) {
    $command = Get-Command ISCC.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($command) { $Compiler = $command.Source }
    foreach ($root in @("$env:LOCALAPPDATA\Programs", $env:ProgramFiles, [Environment]::GetFolderPath('ProgramFilesX86'))) {
        if ($Compiler -or -not $root) { continue }
        $candidate = Join-Path $root 'Inno Setup 6\ISCC.exe'
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { $Compiler = $candidate }
    }
}
if (-not $Compiler) { throw 'Install Inno Setup 6 or specify -Compiler <path to ISCC.exe>.' }
$Compiler = (Resolve-Path -LiteralPath $Compiler).ProviderPath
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
    & $Compiler /Qp "/DARCH=$Arch" "/DAppExe=$($file.FullName)" "/DReleaseVersion=$releaseVersion" 'installer.iss'
    if ($LASTEXITCODE -ne 0) { throw 'Installer build failed.' }
    $name = "YukiDesk-Setup-$Arch-$releaseVersion.exe"
    $path = Join-Path $PSScriptRoot "installers\$name"
    $sum = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
    $manifest = Join-Path $PSScriptRoot "installers\SHA256SUMS-$releaseVersion-$Arch.txt"
    Set-Content -Encoding Ascii -LiteralPath $manifest -Value "$sum  $name"
    Write-Output "$sum  $name"
    Write-Output "Manifest: $manifest"
} finally {
    Pop-Location
}
