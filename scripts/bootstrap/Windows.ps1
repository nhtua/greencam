# GreenCam developer bootstrap - Windows 11 (x86_64).
#
# Checks and prints install commands for dependencies needed to build, test, and QA
# GreenCam on Windows 11 (M8+M9 spec section 8.2, docs/modules/m8-m9-for-windows-11/spec.md):
#   Platform & arch      Windows 11 build >= 22000 (warn below), x86_64 (exit 2 otherwise)
#   Smart App Control    VerifiedAndReputablePolicyState must be 0 (Off) for unsigned dev builds
#   MSVC Build Tools     vswhere.exe + VC++ tools + Windows 11 SDK (KitsRoot10, Include\10.0.*)
#   VC++ Redistributable vcruntime140.dll and msvcp140.dll in System32
#   rustup + cargo       1.100.0 toolchain + wasm32-unknown-unknown target (Tier-2 plugins)
#   ONNX Runtime         1.32.0 + WebGPU Plugin EP 0.6.0 into ORT_HOME, SHA-256 checked (spec section 8.1)
#   Python 3.12          real interpreter with venv + ensurepip (skips WindowsApps stubs)
#   ONNX tools venv      %LOCALAPPDATA%\greencam\GreenCam\cache\onnxsim-venv (onnx, onnxsim)
#   WiX v5               dotnet global tool wix 5.0.2 (for MSI packaging)
#
# Not installed: nasm, cmake, turbojpeg, v4l2loopback.
# Never requires Administrator.
# Constants match crates/greencam-io/src/setup_helper.rs::windows_recipe (spec section 8.1).
#
# Usage (PowerShell 5.1+):
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\bootstrap\Windows.ps1

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$ProgressPreference = 'SilentlyContinue'

if ($args.Count -gt 0) {
    Write-Error "Unknown argument: $($args[0]) (this script takes no arguments)."
    exit 2
}

$ORT_VERSION = "1.32.0"
$ORT_URL = "https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/onnxruntime-win-x64-1.32.0.zip"
$ORT_SHA256 = "aaa1d04fcf86bd31e84b90bc0cbde80e632bd0720dcc5d8ba05c4fe45c09d127"
$WEBGPU_EP_VERSION = "0.6.0"
$WEBGPU_EP_URL = "https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime.ep.webgpu/0.6.0/microsoft.ml.onnxruntime.ep.webgpu.0.6.0.nupkg"
$WEBGPU_EP_SHA256 = "ec1123d85edff3dd4aa6ed40adcf55df6d69c60319f4430732d930e3db5f83e7"

$RequiredRustVersion = '1.100.0'
$RequiredRustTarget  = 'wasm32-unknown-unknown'
$RequiredWixVersion  = '5.0.2'
$ORT_HOME            = Join-Path $env:LOCALAPPDATA "greencam\GreenCam\data\runtime\onnxruntime-$ORT_VERSION"
$ORT_LIB             = Join-Path $ORT_HOME 'lib\onnxruntime.dll'
$WEBGPU_EP_LIB       = Join-Path $ORT_HOME 'lib\onnxruntime_providers_webgpu.dll'
$VenvDir             = Join-Path $env:LOCALAPPDATA 'greencam\GreenCam\cache\onnxsim-venv'

function Write-Section {
    param([string]$Title)
    Write-Host ""
    Write-Host "=== $Title ==="
}

function Find-ExecutableOnPath {
    param([string]$Name)
    $cmd = Get-Command -Name $Name -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -ne $cmd) {
        return $cmd.Source
    }
    return $null
}

function Test-RealPython312 {
    param([string]$ExePath)
    if ([string]::IsNullOrWhiteSpace($ExePath)) {
        return $false
    }
    if ($ExePath -like '*\Microsoft\WindowsApps\*') {
        return $false
    }
    if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
        return $false
    }
    $prevPref = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        & $ExePath -c "import sys, venv, ensurepip; raise SystemExit(0 if sys.version_info[:2] == (3, 12) else 1)" 1>$null 2>$null
        return ($LASTEXITCODE -eq 0)
    }
    finally {
        $ErrorActionPreference = $prevPref
    }
}

# --- Platform & arch ----------------------------------------------------------
Write-Section 'Platform & Architecture'

$osArch = $env:PROCESSOR_ARCHITECTURE
if (-not [string]::IsNullOrWhiteSpace($env:PROCESSOR_ARCHITEW6432)) {
    $osArch = $env:PROCESSOR_ARCHITEW6432
}
if ($osArch -ne 'AMD64') {
    Write-Host "ERROR: GreenCam Windows bootstrap requires x86_64 (AMD64), detected: $osArch" -ForegroundColor Red
    exit 2
}

$buildNumber = 0
$cvKey = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
if (Test-Path -LiteralPath $cvKey) {
    $cvProps = Get-ItemProperty -LiteralPath $cvKey -ErrorAction SilentlyContinue
    if ($null -ne $cvProps -and $null -ne $cvProps.PSObject.Properties['CurrentBuildNumber']) {
        [void][int]::TryParse([string]$cvProps.CurrentBuildNumber, [ref]$buildNumber)
    }
}
if ($buildNumber -eq 0) {
    $buildNumber = [System.Environment]::OSVersion.Version.Build
}

if ($buildNumber -lt 22000) {
    Write-Warning "Windows build $buildNumber is below Windows 11 (22000). M9 virtual camera requires Windows 11 build >= 22000."
}
else {
    Write-Host "OK: Windows 11 build $buildNumber ($osArch)."
}

# --- Smart App Control --------------------------------------------------------
Write-Section 'Smart App Control'

$sacKey = 'HKLM:\SYSTEM\CurrentControlSet\Control\CI\Policy'
$sacState = $null
if (Test-Path -LiteralPath $sacKey) {
    $sacProps = Get-ItemProperty -LiteralPath $sacKey -ErrorAction SilentlyContinue
    if ($null -ne $sacProps -and $null -ne $sacProps.PSObject.Properties['VerifiedAndReputablePolicyState']) {
        $sacState = [int]$sacProps.VerifiedAndReputablePolicyState
    }
}
if ($null -ne $sacState -and $sacState -ne 0) {
    $sacLabel = 'Unknown'
    if ($sacState -eq 1) {
        $sacLabel = 'Enforce (1)'
    }
    elseif ($sacState -eq 2) {
        $sacLabel = 'Evaluation (2)'
    }
    Write-Host "WARNING: Smart App Control is enabled: $sacLabel." -ForegroundColor Yellow
    Write-Host "Unsigned dev builds, cargo build scripts, and unsigned greencam_media_source.dll"
    Write-Host "will be blocked with no 'Run anyway' bypass unless Smart App Control is turned off (0)."
    Write-Host "Instructions:"
    Write-Host "  Open Windows Security -> App & browser control -> Smart App Control settings"
    Write-Host "  Set Smart App Control to Off (note: Windows does not let you re-enable it without a reset)."
    Write-Host "  Then rerun this script."
    exit 2
}
elseif ($null -eq $sacState) {
    Write-Host "OK: Smart App Control registry value not present (treated as Off)."
}
else {
    Write-Host "OK: Smart App Control is Off (0)."
}

# --- MSVC Build Tools & Windows 11 SDK ----------------------------------------
Write-Section 'MSVC Build Tools & Windows 11 SDK'

$vswherePath = Find-ExecutableOnPath -Name 'vswhere.exe'
if ($null -eq $vswherePath -and -not [string]::IsNullOrWhiteSpace(${env:ProgramFiles(x86)})) {
    $candidateVswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path -LiteralPath $candidateVswhere -PathType Leaf) {
        $vswherePath = $candidateVswhere
    }
}

$msvcInstallPath = $null
if ($null -ne $vswherePath) {
    $prevPref = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        $vsOut = & $vswherePath -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
        if ($LASTEXITCODE -eq 0 -and -not [string]::IsNullOrWhiteSpace($vsOut)) {
            $msvcInstallPath = ($vsOut | Select-Object -First 1).Trim()
        }
    }
    finally {
        $ErrorActionPreference = $prevPref
    }
}

$sdkRoot = $null
$sdkVersion = $null
$kitsKeys = @(
    'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots',
    'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots'
)
foreach ($kitsKey in $kitsKeys) {
    if (Test-Path -LiteralPath $kitsKey) {
        $kitsProps = Get-ItemProperty -LiteralPath $kitsKey -ErrorAction SilentlyContinue
        if ($null -ne $kitsProps -and $null -ne $kitsProps.PSObject.Properties['KitsRoot10']) {
            $candidateRoot = [string]$kitsProps.KitsRoot10
            $includeDir = Join-Path $candidateRoot 'Include'
            if (Test-Path -LiteralPath $includeDir -PathType Container) {
                $sdkDirs = @(Get-ChildItem -LiteralPath $includeDir -Directory -Filter '10.0.*' -ErrorAction SilentlyContinue | Sort-Object -Property Name -Descending)
                if ($sdkDirs.Count -gt 0) {
                    $sdkRoot = $candidateRoot
                    $sdkVersion = $sdkDirs[0].Name
                    break
                }
            }
        }
    }
}

if ([string]::IsNullOrWhiteSpace($msvcInstallPath) -or [string]::IsNullOrWhiteSpace($sdkRoot)) {
    if ([string]::IsNullOrWhiteSpace($msvcInstallPath)) {
        Write-Host "MISSING: MSVC Build Tools (Microsoft.VisualStudio.Component.VC.Tools.x86.x64)." -ForegroundColor Red
    }
    if ([string]::IsNullOrWhiteSpace($sdkRoot)) {
        Write-Host "MISSING: Windows 11 SDK (KitsRoot10\Include\10.0.*)." -ForegroundColor Red
    }
    Write-Host "Install with:"
    Write-Host '  winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"'
    Write-Host "Then rerun this script."
    exit 2
}
Write-Host "OK: MSVC Build Tools at $msvcInstallPath"
Write-Host "OK: Windows SDK $sdkVersion at $sdkRoot"

# --- VC++ Redistributable -----------------------------------------------------
Write-Section 'VC++ Redistributable'

$sys32 = Join-Path $env:SystemRoot 'System32'
$missingRedist = @()
foreach ($dll in @('vcruntime140.dll', 'msvcp140.dll')) {
    $dllPath = Join-Path $sys32 $dll
    if (-not (Test-Path -LiteralPath $dllPath -PathType Leaf)) {
        $missingRedist += $dll
    }
}
if ($missingRedist.Count -gt 0) {
    Write-Host "MISSING: VC++ Redistributable DLLs in ${sys32}: $($missingRedist -join ', ')" -ForegroundColor Red
    Write-Host "Install with:"
    Write-Host "  winget install --id Microsoft.VCRedist.2015+.x64 -e"
    Write-Host "Then rerun this script."
    exit 2
}
Write-Host "OK: vcruntime140.dll and msvcp140.dll present in $sys32."

# --- Rust ---------------------------------------------------------------------
Write-Section 'Rust Toolchain'

$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
$rustupPath = Find-ExecutableOnPath -Name 'rustup.exe'
if ($null -eq $rustupPath) {
    $candidateRustup = Join-Path $cargoBin 'rustup.exe'
    if (Test-Path -LiteralPath $candidateRustup -PathType Leaf) {
        $rustupPath = $candidateRustup
    }
}
$cargoPath = Find-ExecutableOnPath -Name 'cargo.exe'
if ($null -eq $cargoPath) {
    $candidateCargo = Join-Path $cargoBin 'cargo.exe'
    if (Test-Path -LiteralPath $candidateCargo -PathType Leaf) {
        $cargoPath = $candidateCargo
    }
}

if ($null -eq $rustupPath -or $null -eq $cargoPath) {
    Write-Host "MISSING: rustup/cargo not found on PATH or in $cargoBin." -ForegroundColor Red
    Write-Host "Install Rust with:"
    Write-Host "  winget install --id Rustlang.Rustup -e"
    Write-Host "  (or download from https://rustup.rs)"
    Write-Host "Then open a new terminal, run:"
    Write-Host "  rustup toolchain install $RequiredRustVersion"
    Write-Host "And rerun this script."
    exit 2
}

$prevPref = $ErrorActionPreference
try {
    $ErrorActionPreference = 'Continue'
    $toolchains = & $rustupPath toolchain list 2>$null
    $tcExit = $LASTEXITCODE
}
finally {
    $ErrorActionPreference = $prevPref
}

$hasRequiredToolchain = $false
if ($tcExit -eq 0 -and $null -ne $toolchains) {
    foreach ($line in @($toolchains)) {
        if ($line -match ('^' + [regex]::Escape($RequiredRustVersion) + '(\s|-|$)')) {
            $hasRequiredToolchain = $true
            break
        }
    }
}
if (-not $hasRequiredToolchain) {
    Write-Host "MISSING: Rust toolchain $RequiredRustVersion is not installed." -ForegroundColor Red
    Write-Host "Install with:"
    Write-Host "  rustup toolchain install $RequiredRustVersion"
    Write-Host "Then rerun this script."
    exit 2
}
Write-Host "OK: rustup/cargo and toolchain $RequiredRustVersion present."

$prevPref = $ErrorActionPreference
try {
    $ErrorActionPreference = 'Continue'
    $installedTargets = & $rustupPath target list --installed --toolchain $RequiredRustVersion 2>$null
    $tgtExit = $LASTEXITCODE
}
finally {
    $ErrorActionPreference = $prevPref
}

$hasTarget = $false
if ($tgtExit -eq 0 -and $null -ne $installedTargets) {
    foreach ($line in @($installedTargets)) {
        if ($line.Trim() -eq $RequiredRustTarget) {
            $hasTarget = $true
            break
        }
    }
}
if (-not $hasTarget) {
    Write-Host "Installing Rust target $RequiredRustTarget for toolchain $RequiredRustVersion..."
    $prevPref = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        & $rustupPath target add $RequiredRustTarget --toolchain $RequiredRustVersion
        if ($LASTEXITCODE -ne 0) {
            Write-Host "ERROR: Failed to install Rust target $RequiredRustTarget." -ForegroundColor Red
            exit 1
        }
    }
    finally {
        $ErrorActionPreference = $prevPref
    }
}
else {
    Write-Host "OK: Rust target $RequiredRustTarget already installed."
}

function Download-AndVerifyFile {
    param(
        [string]$Url,
        [string]$OutFile,
        [string]$ExpectedSha256,
        [string]$Label
    )
    Write-Host "Downloading $Label..."
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        Invoke-WebRequest -UseBasicParsing -Uri $Url -OutFile $OutFile
    }
    catch {
        if (Test-Path -LiteralPath $OutFile) {
            Remove-Item -LiteralPath $OutFile -Force -ErrorAction SilentlyContinue
        }
        Write-Host "ERROR: Download failed for ${Url}: $($_.Exception.Message)" -ForegroundColor Red
        exit 1
    }

    $gotSha = (Get-FileHash -LiteralPath $OutFile -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($gotSha -ne $ExpectedSha256.ToLowerInvariant()) {
        Remove-Item -LiteralPath $OutFile -Force -ErrorAction SilentlyContinue
        Write-Host "ERROR: SHA-256 mismatch for $Url" -ForegroundColor Red
        Write-Host "  expected $($ExpectedSha256.ToLowerInvariant())" -ForegroundColor Red
        Write-Host "  got      $gotSha" -ForegroundColor Red
        exit 1
    }
}

function Expand-ZipArchive {
    param(
        [string]$ArchivePath,
        [string]$DestinationDir
    )
    # PowerShell 5.1 Expand-Archive rejects .nupkg; ZipFile handles both .zip and .nupkg.
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    if (Test-Path -LiteralPath $DestinationDir) {
        Remove-Item -LiteralPath $DestinationDir -Recurse -Force
    }
    [System.IO.Compression.ZipFile]::ExtractToDirectory($ArchivePath, $DestinationDir)
}

# --- ONNX Runtime + WebGPU Plugin EP (spec section 8.1) ----------------------
Write-Section 'ONNX Runtime & WebGPU Plugin EP'

if ((Test-Path -LiteralPath $ORT_LIB -PathType Leaf) -and (Test-Path -LiteralPath $WEBGPU_EP_LIB -PathType Leaf)) {
    Write-Host "OK: ONNX Runtime $ORT_VERSION and WebGPU Plugin EP $WEBGPU_EP_VERSION already installed: $ORT_HOME"
}
else {
    $ortParent = Split-Path -Parent $ORT_HOME
    if (-not (Test-Path -LiteralPath $ortParent -PathType Container)) {
        New-Item -ItemType Directory -Path $ortParent -Force | Out-Null
    }
    $runId = [System.Guid]::NewGuid().ToString('N').Substring(0, 8)
    $ortTmp = Join-Path $ortParent "onnxruntime-win-x64-$ORT_VERSION-$runId.zip"
    $epTmp = Join-Path $ortParent "onnxruntime-ep-webgpu-$WEBGPU_EP_VERSION-$runId.nupkg"
    $ortExtractDir = Join-Path $ortParent "ort-extract-$ORT_VERSION-$runId"
    $epExtractDir = Join-Path $ortParent "webgpu-ep-extract-$WEBGPU_EP_VERSION-$runId"
    $ortPartial = "$ORT_HOME.partial"

    try {
        Download-AndVerifyFile -Url $ORT_URL -OutFile $ortTmp -ExpectedSha256 $ORT_SHA256 -Label "ONNX Runtime $ORT_VERSION (win-x64)"
        Download-AndVerifyFile -Url $WEBGPU_EP_URL -OutFile $epTmp -ExpectedSha256 $WEBGPU_EP_SHA256 -Label "Microsoft.ML.OnnxRuntime.EP.WebGpu $WEBGPU_EP_VERSION"

        if (Test-Path -LiteralPath $ortPartial) {
            Remove-Item -LiteralPath $ortPartial -Recurse -Force
        }
        New-Item -ItemType Directory -Path $ortPartial -Force | Out-Null

        Write-Host "Extracting ONNX Runtime $ORT_VERSION..."
        Expand-ZipArchive -ArchivePath $ortTmp -DestinationDir $ortExtractDir
        $ortRoot = Join-Path $ortExtractDir "onnxruntime-win-x64-$ORT_VERSION"
        if (-not (Test-Path -LiteralPath $ortRoot -PathType Container)) {
            $firstDir = Get-ChildItem -LiteralPath $ortExtractDir -Directory | Select-Object -First 1
            if ($null -eq $firstDir) {
                throw "Unexpected ONNX Runtime archive layout (no top-level directory)."
            }
            $ortRoot = $firstDir.FullName
        }
        Get-ChildItem -LiteralPath $ortRoot | ForEach-Object {
            Copy-Item -LiteralPath $_.FullName -Destination $ortPartial -Recurse -Force
        }

        Write-Host "Extracting WebGPU Plugin EP $WEBGPU_EP_VERSION..."
        Expand-ZipArchive -ArchivePath $epTmp -DestinationDir $epExtractDir
        $epNativeDir = Join-Path $epExtractDir 'runtimes\win-x64\native'
        if (-not (Test-Path -LiteralPath $epNativeDir -PathType Container)) {
            throw "WebGPU Plugin EP archive missing runtimes\win-x64\native."
        }
        $partialLib = Join-Path $ortPartial 'lib'
        if (-not (Test-Path -LiteralPath $partialLib -PathType Container)) {
            New-Item -ItemType Directory -Path $partialLib -Force | Out-Null
        }
        Get-ChildItem -LiteralPath $epNativeDir | ForEach-Object {
            Copy-Item -LiteralPath $_.FullName -Destination $partialLib -Recurse -Force
        }

        foreach ($requiredRel in @(
            'lib\onnxruntime.dll',
            'lib\onnxruntime_providers_shared.dll',
            'lib\onnxruntime_providers_webgpu.dll',
            'lib\dxcompiler.dll',
            'lib\D3D12'
        )) {
            $requiredPath = Join-Path $ortPartial $requiredRel
            if (-not (Test-Path -LiteralPath $requiredPath)) {
                throw "Staged ONNX Runtime directory missing $requiredRel."
            }
        }

        if (Test-Path -LiteralPath $ORT_HOME) {
            Remove-Item -LiteralPath $ORT_HOME -Recurse -Force
        }
        Move-Item -LiteralPath $ortPartial -Destination $ORT_HOME
        Write-Host "Installed ONNX Runtime $ORT_VERSION + WebGPU Plugin EP ${WEBGPU_EP_VERSION}: $ORT_HOME"
    }
    catch {
        if (Test-Path -LiteralPath $ortPartial) {
            Remove-Item -LiteralPath $ortPartial -Recurse -Force -ErrorAction SilentlyContinue
        }
        Write-Host "ERROR: Failed to install ONNX Runtime: $($_.Exception.Message)" -ForegroundColor Red
        exit 1
    }
    finally {
        foreach ($tmpItem in @($ortTmp, $epTmp, $ortExtractDir, $epExtractDir)) {
            if (Test-Path -LiteralPath $tmpItem) {
                Remove-Item -LiteralPath $tmpItem -Recurse -Force -ErrorAction SilentlyContinue
            }
        }
    }
}

# --- Python 3.12 --------------------------------------------------------------
Write-Section 'Python 3.12'

$pythonCandidates = @()

$pyLauncher = Find-ExecutableOnPath -Name 'py.exe'
if ($null -ne $pyLauncher) {
    $prevPref = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        $pyOut = & $pyLauncher -3.12 -c "import sys; print(sys.executable)" 2>$null
        if ($LASTEXITCODE -eq 0 -and -not [string]::IsNullOrWhiteSpace($pyOut)) {
            $pythonCandidates += ($pyOut | Select-Object -First 1).Trim()
        }
    }
    finally {
        $ErrorActionPreference = $prevPref
    }
}

foreach ($name in @('python.exe', 'python3.exe')) {
    $cmds = @(Get-Command -Name $name -CommandType Application -All -ErrorAction SilentlyContinue)
    foreach ($cmd in $cmds) {
        if (-not [string]::IsNullOrWhiteSpace($cmd.Source)) {
            $pythonCandidates += $cmd.Source
        }
    }
}

if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
    $pythonCandidates += (Join-Path $env:LOCALAPPDATA 'Programs\Python\Python312\python.exe')
}

$python312 = $null
$seenCandidates = @{}
foreach ($cand in $pythonCandidates) {
    if ([string]::IsNullOrWhiteSpace($cand)) {
        continue
    }
    $norm = $cand.ToLowerInvariant()
    if ($seenCandidates.ContainsKey($norm)) {
        continue
    }
    $seenCandidates[$norm] = $true
    if (Test-RealPython312 -ExePath $cand) {
        $python312 = $cand
        break
    }
}

if ($null -eq $python312) {
    Write-Host "MISSING: Real Python 3.12 with venv and ensurepip (Microsoft\WindowsApps stubs skipped)." -ForegroundColor Red
    Write-Host "Install with:"
    Write-Host "  winget install --id Python.Python.3.12 -e --scope user --silent --accept-package-agreements --accept-source-agreements"
    Write-Host "Then open a new terminal and rerun this script."
    exit 2
}
Write-Host "OK: Python 3.12 with venv and ensurepip: $python312"

# --- ONNX tools venv (spec section 8.2) ---------------------------------------
Write-Section 'ONNX Tools venv'

$venvPython = Join-Path $VenvDir 'Scripts\python.exe'
$venvReady = $false
if (Test-Path -LiteralPath $venvPython -PathType Leaf) {
    $prevPref = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        & $venvPython -c "import onnx, onnxsim" 1>$null 2>$null
        $venvReady = ($LASTEXITCODE -eq 0)
    }
    finally {
        $ErrorActionPreference = $prevPref
    }
}

if ($venvReady) {
    Write-Host "OK: onnx/onnxsim venv ready: $VenvDir"
}
else {
    $venvParent = Split-Path -Parent $VenvDir
    if (-not (Test-Path -LiteralPath $venvParent -PathType Container)) {
        New-Item -ItemType Directory -Path $venvParent -Force | Out-Null
    }
    Write-Host "Creating onnxsim-venv at $VenvDir..."
    $prevPref = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        & $python312 -m venv --clear $VenvDir
        if ($LASTEXITCODE -ne 0) {
            Write-Host "ERROR: Failed to create venv at $VenvDir." -ForegroundColor Red
            exit 1
        }
        # Never run pip.exe install --upgrade pip on Windows.
        & $venvPython -m pip install --upgrade pip onnx onnxsim
        if ($LASTEXITCODE -ne 0) {
            Write-Host "ERROR: Failed to install pip, onnx, and onnxsim into $VenvDir." -ForegroundColor Red
            exit 1
        }
    }
    finally {
        $ErrorActionPreference = $prevPref
    }
    Write-Host "OK: Installed onnx and onnxsim into $VenvDir"
}

# --- WiX v5 (MSI packaging) ---------------------------------------------------
Write-Section 'WiX v5 (MSI packaging)'

$dotnetToolsDir = Join-Path $env:USERPROFILE '.dotnet\tools'
$wixPath = Find-ExecutableOnPath -Name 'wix.exe'
if ($null -eq $wixPath) {
    $candidateWix = Join-Path $dotnetToolsDir 'wix.exe'
    if (Test-Path -LiteralPath $candidateWix -PathType Leaf) {
        $wixPath = $candidateWix
    }
}

if ($null -eq $wixPath) {
    $dotnetPath = Find-ExecutableOnPath -Name 'dotnet.exe'
    if ($null -eq $dotnetPath) {
        Write-Host "MISSING: .NET SDK 8 (required to install WiX $RequiredWixVersion for MSI packaging)." -ForegroundColor Red
        Write-Host "Install with:"
        Write-Host "  winget install --id Microsoft.DotNet.SDK.8 -e"
        Write-Host "Then open a new terminal, run:"
        Write-Host "  dotnet tool install --global wix --version $RequiredWixVersion"
        Write-Host "And rerun this script."
        exit 2
    }
    Write-Host "Installing WiX $RequiredWixVersion global .NET tool..."
    $prevPref = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        & $dotnetPath tool install --global wix --version $RequiredWixVersion
        if ($LASTEXITCODE -ne 0) {
            Write-Host "ERROR: Failed to install WiX $RequiredWixVersion." -ForegroundColor Red
            exit 1
        }
    }
    finally {
        $ErrorActionPreference = $prevPref
    }
    $wixPath = Join-Path $dotnetToolsDir 'wix.exe'
    Write-Host "OK: Installed WiX $RequiredWixVersion at $wixPath"
    if ($null -eq (Find-ExecutableOnPath -Name 'wix.exe')) {
        Write-Warning "$dotnetToolsDir is not on PATH in this terminal. Open a new terminal before running package-windows-msi.ps1."
    }
}
else {
    $prevPref = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        $wixVer = (& $wixPath --version 2>$null | Select-Object -First 1)
        $wixExit = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $prevPref
    }
    if ($wixExit -eq 0 -and -not [string]::IsNullOrWhiteSpace($wixVer)) {
        Write-Host "OK: WiX $($wixVer.Trim()) at $wixPath"
    }
    else {
        Write-Host "OK: WiX found at $wixPath"
    }
}

# Ensure WiX UI and Util extensions required by GreenCam.wxs are installed.
$prevPref = $ErrorActionPreference
try {
    $ErrorActionPreference = 'Continue'
    $extList = (& $wixPath extension list --global 2>$null) -join "`n"
    foreach ($ext in @("WixToolset.UI.wixext/$RequiredWixVersion", "WixToolset.Util.wixext/$RequiredWixVersion")) {
        $extId = $ext.Split('/')[0]
        if ($extList -notmatch [regex]::Escape($extId)) {
            Write-Host "Installing WiX extension $ext..."
            & $wixPath extension add --global $ext
            if ($LASTEXITCODE -ne 0) {
                Write-Host "ERROR: Failed to install WiX extension $ext." -ForegroundColor Red
                exit 1
            }
        }
    }
}
finally {
    $ErrorActionPreference = $prevPref
}

# --- Verify -------------------------------------------------------------------
$fail = $false
if (-not (Test-Path -LiteralPath $ORT_LIB -PathType Leaf)) {
    Write-Host "MISSING: ONNX Runtime ($ORT_LIB)" -ForegroundColor Red
    $fail = $true
}
if (-not (Test-Path -LiteralPath $WEBGPU_EP_LIB -PathType Leaf)) {
    Write-Host "MISSING: WebGPU Plugin EP ($WEBGPU_EP_LIB)" -ForegroundColor Red
    $fail = $true
}
if (-not (Test-Path -LiteralPath $venvPython -PathType Leaf)) {
    Write-Host "MISSING: onnxsim-venv Python ($venvPython)" -ForegroundColor Red
    $fail = $true
}
else {
    $prevPref = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        & $venvPython -c "import onnx, onnxsim" 1>$null 2>$null
        if ($LASTEXITCODE -ne 0) {
            Write-Host "MISSING: onnx/onnxsim in $VenvDir" -ForegroundColor Red
            $fail = $true
        }
    }
    finally {
        $ErrorActionPreference = $prevPref
    }
}
if ($fail) {
    Write-Host "ERROR: Bootstrap finished with problems - fix the MISSING items above." -ForegroundColor Red
    exit 1
}

# --- Summary ------------------------------------------------------------------
Write-Host ""
Write-Host "GreenCam Windows 11 dev environment ready."
Write-Host "In each terminal that runs tests or the app from cargo, set:"
Write-Host "  `$env:ORT_DYLIB_PATH = `"$ORT_HOME\lib\onnxruntime.dll`""
Write-Host "Next steps:"
Write-Host "  cargo fmt --all -- --check"
Write-Host "  cargo clippy --locked --all-targets --all-features -- -D warnings"
Write-Host "  cargo test --workspace"
