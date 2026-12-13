# Bouwt de installers van sftp-mount in target\installer:
#   sftp-mount.msi        alleen sftp-mount (WinFsp moet er al zijn, bv. via Intune)
#   sftp-mount-setup.exe  installeert WinFsp als dat ontbreekt, daarna sftp-mount.msi
#
#   .\installer\build.ps1                       # alles: exe's, msi en setup
#   .\installer\build.ps1 -Stap msi -SkipCargo  # alleen de msi, exe's staan al in target\release
#   .\installer\build.ps1 -Stap bundle          # alleen de setup, msi staat al klaar
#   .\installer\build.ps1 -WinFspMsi <pad>      # eigen WinFsp-msi in plaats van de vastgezette versie
#
# In CI worden de stappen los aangeroepen, zodat er tussendoor gesigneerd kan worden.
# Vereist: Rust (MSVC) en de .NET SDK. WiX wordt als dotnet-tool geïnstalleerd.

param(
    [ValidateSet("alles", "msi", "bundle")]
    [string]$Stap = "alles",
    [string]$WinFspMsi,
    [switch]$SkipCargo
)

$ErrorActionPreference = "Stop"
$WixVersion = "5.0.2"
$root = Split-Path $PSScriptRoot -Parent
$out = Join-Path $root "target\installer"
$bin = Join-Path $root "target\release"
$msi = Join-Path $out "sftp-mount.msi"
$setup = Join-Path $out "sftp-mount-setup.exe"
New-Item -ItemType Directory -Force $out | Out-Null

function Invoke-Checked {
    param([string]$Exe, [string[]]$Arguments)
    & $Exe @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Exe $($Arguments -join ' ') faalde (exitcode $LASTEXITCODE)" }
}

# Versie uit Cargo.toml (workspace.package.version)
$version = (Select-String -Path (Join-Path $root "Cargo.toml") -Pattern '^version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
Write-Host "sftp-mount $version"

# WiX als dotnet-tool, met de benodigde extensies
$env:PATH += ";$env:USERPROFILE\.dotnet\tools"
if (-not (Get-Command wix -ErrorAction SilentlyContinue)) {
    Invoke-Checked dotnet @("tool", "install", "--global", "wix", "--version", $WixVersion)
}
foreach ($ext in "WixToolset.BootstrapperApplications.wixext", "WixToolset.Util.wixext") {
    Invoke-Checked wix @("extension", "add", "-g", "$ext/$WixVersion")
}

if ($Stap -in "alles", "msi") {
    if (-not $SkipCargo) {
        Invoke-Checked cargo @("build", "--release", "--manifest-path", (Join-Path $root "Cargo.toml"), "-p", "winfsp-mount", "-p", "sftp-tray")
    }
    Invoke-Checked wix @("build", "-arch", "x64",
        "-d", "Version=$version", "-d", "BinDir=$bin",
        "-o", $msi, (Join-Path $PSScriptRoot "sftp-mount.wxs"))
    Write-Host "Gemaakt: $msi"
}

if ($Stap -in "alles", "bundle") {
    if (-not $WinFspMsi) {
        # Vaste versie met controle op de hash; bijwerken = deze drie regels aanpassen.
        $winfspUrl = "https://github.com/winfsp/winfsp/releases/download/v2.2/winfsp-2.2.26323.msi"
        $winfspSha256 = "36CE01F9EEDBBE6842B7FB4BEDC79D7D4F71983E8ACEB6877B46A07B331C7E19"
        $WinFspMsi = Join-Path $out "winfsp-2.2.26323.msi"
        if (-not (Test-Path $WinFspMsi)) {
            Write-Host "WinFsp downloaden: $winfspUrl"
            Invoke-WebRequest $winfspUrl -OutFile $WinFspMsi
        }
        $hash = (Get-FileHash $WinFspMsi -Algorithm SHA256).Hash
        if ($hash -ne $winfspSha256) {
            Remove-Item $WinFspMsi
            throw "SHA256 van WinFsp klopt niet: $hash (verwacht $winfspSha256)"
        }
    }
    Invoke-Checked wix @("build",
        "-ext", "WixToolset.BootstrapperApplications.wixext", "-ext", "WixToolset.Util.wixext",
        "-d", "Version=$version", "-d", "Msi=$msi", "-d", "WinFspMsi=$WinFspMsi",
        "-o", $setup, (Join-Path $PSScriptRoot "bundle.wxs"))
    Write-Host "Gemaakt: $setup"
}
