# Build and package GreenCam as a 64-bit per-machine WiX v5 MSI installer.
# Compatible with Windows PowerShell 5.1+ and PowerShell 7+.

param(
    [string]$OutDir = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$ProgressPreference = 'SilentlyContinue'

$repoRoot = Split-Path -Parent $PSScriptRoot
$cargoToml = Join-Path $repoRoot 'Cargo.toml'
$vcamManifest = Join-Path $repoRoot 'crates\greencam-io\windows-vcam\Cargo.toml'
$stageDir = Join-Path $repoRoot 'target\msi-stage'
$wxsPath = Join-Path $repoRoot 'packaging\windows\GreenCam.wxs'
$distDir = if ([string]::IsNullOrWhiteSpace($OutDir)) {
    Join-Path $repoRoot 'dist'
} elseif ([System.IO.Path]::IsPathRooted($OutDir)) {
    $OutDir
} else {
    Join-Path (Get-Location).Path $OutDir
}

function Get-WorkspaceVersion {
    param([Parameter(Mandatory = $true)][string]$Path)

    $inWorkspacePackage = $false
    foreach ($line in Get-Content -Path $Path -Encoding UTF8) {
        $trimmed = $line.Trim()
        if ($trimmed -match '^\[(.+)\]$') {
            $inWorkspacePackage = ($Matches[1] -eq 'workspace.package')
            continue
        }
        if ($inWorkspacePackage -and $trimmed -match '^version\s*=\s*"([^"]+)"') {
            return $Matches[1]
        }
    }
    throw "Could not find [workspace.package] version in $Path"
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo not found on PATH.'
}
if (-not (Get-Command wix -ErrorAction SilentlyContinue)) {
    throw 'wix not found on PATH. Install with: dotnet tool install --global wix --version 5.0.2'
}

$envVersion = [Environment]::GetEnvironmentVariable('GREENCAM_VERSION')
$version = if ([string]::IsNullOrWhiteSpace($envVersion)) {
    Get-WorkspaceVersion -Path $cargoToml
} else {
    $envVersion.Trim().TrimStart('v')
}
$msiName = "GreenCam-$version-windows-x86_64.msi"
$msiPath = Join-Path $distDir $msiName

Write-Host "==> GreenCam: Building MSI $msiName"

Push-Location $repoRoot
try {
    Write-Host '==> GreenCam: Building greencam.exe (release)'
    & cargo build --release -p greencam-ui --locked
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build greencam-ui failed with exit code $LASTEXITCODE"
    }

    Write-Host '==> GreenCam: Building greencam_media_source.dll (release)'
    & cargo build --release --manifest-path $vcamManifest --offline
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build windows-vcam failed with exit code $LASTEXITCODE"
    }

    $exeSrc = Join-Path $repoRoot 'target\release\greencam.exe'
    $dllSrc = Join-Path $repoRoot 'crates\greencam-io\windows-vcam\target\release\greencam_media_source.dll'
    $iconSrc = Join-Path $repoRoot 'crates\greencam-ui\assets\greencam.ico'
    $licenseSrc = Join-Path $repoRoot 'LICENSE'
    $pluginsSrc = Join-Path $repoRoot 'plugins'
    $scriptsSrc = Join-Path $repoRoot 'scripts'

    foreach ($required in @($exeSrc, $dllSrc, $iconSrc, $licenseSrc, $pluginsSrc, $scriptsSrc)) {
        if (-not (Test-Path -Path $required)) {
            throw "Required build artifact or asset missing: $required"
        }
    }

    Write-Host "==> GreenCam: Staging files into $stageDir"
    if (Test-Path -Path $stageDir) {
        Remove-Item -Path $stageDir -Recurse -Force
    }
    $stagePlugins = Join-Path $stageDir 'plugins'
    $stageScripts = Join-Path $stageDir 'scripts'
    New-Item -ItemType Directory -Path $stagePlugins -Force | Out-Null
    New-Item -ItemType Directory -Path $stageScripts -Force | Out-Null
    New-Item -ItemType Directory -Path $distDir -Force | Out-Null

    Copy-Item -Path $exeSrc -Destination (Join-Path $stageDir 'greencam.exe') -Force
    Copy-Item -Path $dllSrc -Destination (Join-Path $stageDir 'greencam_media_source.dll') -Force
    Copy-Item -Path $iconSrc -Destination (Join-Path $stageDir 'greencam.ico') -Force
    Copy-Item -Path $licenseSrc -Destination (Join-Path $stageDir 'LICENSE') -Force

    # Wrap LICENSE text as a simple valid RTF for WixUI_Minimal.
    $licenseRaw = Get-Content -Path $licenseSrc -Raw -Encoding UTF8
    $licenseEscaped = $licenseRaw.Replace('\', '\\').Replace('{', '\{').Replace('}', '\}').Replace("`r`n", "\par`r`n").Replace("`n", "\par`r`n")
    $licenseRtf = "{\rtf1\ansi\deff0{\fonttbl{\f0 Consolas;}}\f0\fs16 $licenseEscaped}"
    [System.IO.File]::WriteAllText((Join-Path $stageDir 'LICENSE.rtf'), $licenseRtf, [System.Text.Encoding]::ASCII)

    $pluginSourceItems = Join-Path $pluginsSrc '*'
    Copy-Item -Path $pluginSourceItems -Destination $stagePlugins -Recurse -Force

    $pyScripts = Get-ChildItem -Path $scriptsSrc -Filter '*.py' -File
    foreach ($script in $pyScripts) {
        Copy-Item -Path $script.FullName -Destination (Join-Path $stageScripts $script.Name) -Force
    }

    Write-Host "==> GreenCam: Running wix build -> $msiPath"
    & wix build -arch x64 -ext WixToolset.UI.wixext -ext WixToolset.Util.wixext -d "ProductVersion=$version" -d "StageDir=$stageDir" $wxsPath -o $msiPath
    if ($LASTEXITCODE -ne 0) {
        throw "wix build failed with exit code $LASTEXITCODE"
    }

    if (-not (Test-Path -Path $msiPath)) {
        throw "Expected MSI output not found: $msiPath"
    }

    Write-Host "==> GreenCam: Built $msiPath"
}
finally {
    Pop-Location
}
