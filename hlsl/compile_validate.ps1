# ============================================================================
# RuntimeCore HLSL SM 6.6 + C++20 Interop Compilation & Validation Script
# Auto-locates dxc.exe (PATH / Windows SDK / Vulkan SDK) and compiles all 15
# shader entry points with -WX -O3 -HV 2021 (zero warnings, zero errors).
# Also validates C++20 static_assert layout parity when MSVC cl.exe is present.
# ============================================================================
[CmdletBinding()]
param(
    [switch]$CleanOutput
)

$ErrorActionPreference = "Stop"
$ScriptRoot = Split-Path -Parent $MyInvocation.MyCommand.Definition
$IncludeDir = Join-Path $ScriptRoot "include"
$BuildDir   = Join-Path $ScriptRoot "build\dxil"

function Find-DxcExecutable {
    $cmd = Get-Command dxc.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }

    $candidates = @()
    $winKitsRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
    if (Test-Path $winKitsRoot) {
        $candidates += Get-ChildItem -Path $winKitsRoot -Filter "dxc.exe" -Recurse -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match "\\x64\\dxc\.exe$" } |
            Sort-Object FullName -Descending |
            Select-Object -ExpandProperty FullName
    }

    if ($env:VULKAN_SDK) {
        $vkDxc = Join-Path $env:VULKAN_SDK "Bin\dxc.exe"
        if (Test-Path $vkDxc) { $candidates += $vkDxc }
    }

    if ($candidates.Count -gt 0) { return $candidates[0] }
    return $null
}

$DxcPath = Find-DxcExecutable
if (-not $DxcPath) {
    Write-Warning "dxc.exe was not found in PATH, Windows Kits SDK, or VULKAN_SDK."
    exit 2
}

Write-Host "Using DXC: $DxcPath" -ForegroundColor Cyan
& $DxcPath --version

if (-not (Test-Path $BuildDir)) {
    New-Item -ItemType Directory -Path $BuildDir -Force | Out-Null
}

$ShaderTargets = @(
    # STEP 3: Async Compute Simulation
    @{ File = "simulation\TerrainSnowDeformation.cs.hlsl"; Entry = "CS_UpdateSnowDeformation";     Profile = "cs_6_6" },
    @{ File = "simulation\TerrainSnowDeformation.cs.hlsl"; Entry = "CS_ComputeSnowNormals";        Profile = "cs_6_6" },
    @{ File = "simulation\ParticleSimulation.cs.hlsl";     Entry = "CS_Emit";                      Profile = "cs_6_6" },
    @{ File = "simulation\ParticleSimulation.cs.hlsl";     Entry = "CS_Simulate";                  Profile = "cs_6_6" },
    @{ File = "simulation\ParticleSimulation.cs.hlsl";     Entry = "CS_BuildParticleIndirectArgs"; Profile = "cs_6_6" },
    @{ File = "simulation\VegetationWind.cs.hlsl";         Entry = "CS_DeformVegetation";          Profile = "cs_6_6" },

    # STEP 4: Two-Phase GPU-Driven Visibility & Occlusion Culling
    @{ File = "visibility\HiZPyramid.cs.hlsl";             Entry = "CS_CopyDepthToHiZMip0";        Profile = "cs_6_6" },
    @{ File = "visibility\HiZPyramid.cs.hlsl";             Entry = "CS_BuildHiZMip";               Profile = "cs_6_6" },
    @{ File = "visibility\GpuCulling.cs.hlsl";             Entry = "CS_ResetIndirectAndCullCounters"; Profile = "cs_6_6" },
    @{ File = "visibility\GpuCulling.cs.hlsl";             Entry = "CS_CullMainPass";              Profile = "cs_6_6" },
    @{ File = "visibility\GpuCulling.cs.hlsl";             Entry = "CS_BuildCullIndirectArgs";     Profile = "cs_6_6" },
    @{ File = "visibility\GpuCulling.cs.hlsl";             Entry = "CS_CullPostPass";              Profile = "cs_6_6" },

    # STEP 5: Deferred G-Buffer & Tiled Compute Lighting
    @{ File = "gbuffer\GBuffer.vs.hlsl";                   Entry = "VS_GBufferMain";               Profile = "vs_6_6" },
    @{ File = "gbuffer\GBuffer.ps.hlsl";                   Entry = "PS_GBufferMain";               Profile = "ps_6_6" },
    @{ File = "gbuffer\DeferredLighting.cs.hlsl";          Entry = "CS_DeferredLightingMain";      Profile = "cs_6_6" }
)

$PassCount = 0
$FailCount = 0

foreach ($target in $ShaderTargets) {
    $srcPath = Join-Path $ScriptRoot $target.File
    $outName = "{0}.{1}.dxil" -f [System.IO.Path]::GetFileNameWithoutExtension($target.File), $target.Entry
    $outPath = Join-Path $BuildDir $outName

    $dxcArgs = @(
        "-T", $target.Profile,
        "-E", $target.Entry,
        "-HV", "2021",
        "-O3",
        "-WX",
        "-Ges",
        "-I", $IncludeDir,
        "-Fo", $outPath,
        $srcPath
    )

    Write-Host ("Compiling [{0}] {1} :: {2} ..." -f $target.Profile, $target.File, $target.Entry) -NoNewline
    $output = & $DxcPath @dxcArgs 2>&1
    if ($LASTEXITCODE -eq 0) {
        $sizeBytes = (Get-Item $outPath).Length
        Write-Host (" OK ({0} bytes)" -f $sizeBytes) -ForegroundColor Green
        $PassCount++
    } else {
        Write-Host " FAILED" -ForegroundColor Red
        $output | ForEach-Object { Write-Host $_ -ForegroundColor Yellow }
        $FailCount++
    }
}

# Optional C++20 Header Parity Validation via MSVC / Clang if available
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
if (Test-Path $vswhere) {
    $vsPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($vsPath) {
        $vcvars = Join-Path $vsPath "VC\Auxiliary\Build\vcvars64.bat"
        if (Test-Path $vcvars) {
            $fgHeader = Join-Path $IncludeDir "FrameGraphBindings.h"
            Write-Host "Validating C++20 Interop Headers (SharedTypes.hlsli + FrameGraphBindings.h) with MSVC /std:c++20 /W4 /WX /Zs ..." -NoNewline
            $cmdLine = "`"$vcvars`" >nul && cl.exe /nologo /TP /std:c++20 /W4 /WX /Zs /I`"$IncludeDir`" `"$fgHeader`""
            $cppOut = & cmd.exe /c $cmdLine 2>&1
            if ($LASTEXITCODE -eq 0) {
                Write-Host " OK" -ForegroundColor Green
            } else {
                Write-Host " FAILED" -ForegroundColor Red
                $cppOut | ForEach-Object { Write-Host $_ -ForegroundColor Yellow }
                $FailCount++
            }
        }
    }
}

if ($CleanOutput -and (Test-Path (Join-Path $ScriptRoot "build"))) {
    Remove-Item -Recurse -Force (Join-Path $ScriptRoot "build")
}

Write-Host ""
Write-Host ("Validation Summary: {0}/{1} HLSL entry points succeeded, Failures: {2}" -f $PassCount, $ShaderTargets.Count, $FailCount) -ForegroundColor Cyan

if ($FailCount -gt 0) {
    exit 1
}
exit 0
