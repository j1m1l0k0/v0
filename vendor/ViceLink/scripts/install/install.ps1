# SPDX-License-Identifier: GPL-3.0-or-later
# Vice Link installer and checker. Run through Install-ViceLink.cmd (next to it in the release zip).
#   Install-ViceLink.cmd          install or update, then check
#   Install-ViceLink.cmd check    only check (after playing: reads the logs and says what went wrong)
param([string]$GameDir = "", [switch]$Check)

$ErrorActionPreference = 'Stop'
$pkg = Split-Path -Parent $MyInvocation.MyCommand.Path
# The game version LarpCity and VODKA run, as LarpCity names its image in logs\play.log.
$BuildHash = 'b99f876b74d4a77f'
$problems = 0

function Say($t)  { Write-Host "  $t" }
function Ok($t)   { Write-Host "  [ OK ] $t" -ForegroundColor Green }
function Warn($t) { Write-Host "  [ !! ] $t" -ForegroundColor Yellow; $script:problems++ }
function Bad($t)  { Write-Host "  [FAIL] $t" -ForegroundColor Red; $script:problems++ }
function Ask($t)  { $a = Read-Host "  $t [y/n]"; return $a -match '^(y|yes)$' }

function Get-Launcher($d) {
    if (-not $d) { return $null }
    if (Test-Path -LiteralPath (Join-Path $d 'bin\larp.exe')) { return 'LarpCity' }
    if (Test-Path -LiteralPath (Join-Path $d 'vodka.exe')) { return 'VODKA' }
    return $null
}

function Find-GameDirs {
    $found = New-Object System.Collections.Generic.List[string]
    # 1. The zip was unpacked inside the launcher folder.
    $d = $pkg
    while ($d) {
        if (Get-Launcher $d) { $found.Add($d) }
        $d = Split-Path -Parent $d
    }
    # 2. Every drive, three folders deep.
    $skip = @('Windows', '$Recycle.Bin', 'System Volume Information', 'ProgramData', 'Recovery', 'PerfLogs')
    foreach ($drv in [System.IO.DriveInfo]::GetDrives()) {
        if ($drv.DriveType -ne 'Fixed' -or -not $drv.IsReady) { continue }
        $level = @($drv.RootDirectory.FullName)
        for ($depth = 0; $depth -lt 3; $depth++) {
            $next = @()
            foreach ($p in $level) {
                try { $subs = [System.IO.Directory]::GetDirectories($p) } catch { continue }
                foreach ($s in $subs) {
                    if ($skip -contains (Split-Path -Leaf $s)) { continue }
                    if (Get-Launcher $s) { $found.Add($s) } else { $next += $s }
                }
            }
            $level = $next
        }
    }
    return @($found | ForEach-Object { $_.TrimEnd('\') } | Sort-Object -Unique)
}

function Pick-Folder {
    Add-Type -AssemblyName System.Windows.Forms
    $f = New-Object System.Windows.Forms.FolderBrowserDialog
    $f.Description = 'Pick your launcher folder: LarpCity = the folder with bin\ in it, VODKA = the folder with vodka.exe in it'
    if ($f.ShowDialog() -eq 'OK') { return $f.SelectedPath }
    return $null
}

Write-Host ""
Write-Host "  Vice Link installer" -ForegroundColor Cyan
Write-Host "  ===================" -ForegroundColor Cyan
Write-Host ""

# --- Where is the game? ---------------------------------------------------------------
$root = $null
if ($GameDir) {
    if (Get-Launcher $GameDir) { $root = $GameDir } else { Bad "No LarpCity or VODKA in $GameDir" }
}
if (-not $root) {
    Say "Looking for LarpCity / VODKA on your drives..."
    $dirs = @(Find-GameDirs)
    if ($dirs.Count -eq 1) {
        $root = $dirs[0]
    } elseif ($dirs.Count -gt 1) {
        Say "Found more than one:"
        for ($i = 0; $i -lt $dirs.Count; $i++) { Say "  $($i + 1)) $($dirs[$i])  ($(Get-Launcher $dirs[$i]))" }
        $n = Read-Host "  Which one? (number)"
        if ($n -match '^\d+$' -and [int]$n -ge 1 -and [int]$n -le $dirs.Count) { $root = $dirs[[int]$n - 1] }
    }
    if (-not $root) {
        Say "Not found by itself. Pick the folder in the window that opens."
        $p = Pick-Folder
        if (Get-Launcher $p) { $root = $p }
    }
}
if (-not $root) {
    Bad "No launcher folder: install LarpCity or VODKA first, then run this again."
    exit 1
}
$launcher = Get-Launcher $root
$mods = Join-Path $root 'mods'
$data = Join-Path $mods 'ViceLink'
Ok "$launcher found: $root"

# --- Install ------------------------------------------------------------------------
if (-not $Check) {
    $srcDll = Join-Path $pkg 'mods\ViceLink.dll'
    if (-not (Test-Path -LiteralPath $srcDll)) {
        Bad "mods\ViceLink.dll is not next to this file: unpack the whole zip first, then run Install-ViceLink.cmd from it."
        exit 1
    }
    while (Get-Process -Name larp, vodka -ErrorAction SilentlyContinue) {
        Warn "The game is running. Close it, then press Enter."
        $script:problems--
        [void](Read-Host)
    }
    New-Item -ItemType Directory -Force $data | Out-Null

    # Files put in the wrong place by hand (the launcher never loads them there).
    foreach ($wrong in @((Join-Path $root 'bin\mods\ViceLink.dll'), (Join-Path $mods 'mods\ViceLink.dll'),
                         (Join-Path $data 'ViceLink.dll'), (Join-Path $root 'ViceLink.dll'))) {
        if (Test-Path -LiteralPath $wrong) {
            Remove-Item -LiteralPath $wrong -Force
            Ok "Removed a copy in the wrong place: $wrong"
        }
    }

    Copy-Item -LiteralPath $srcDll -Destination (Join-Path $mods 'ViceLink.dll') -Force
    Copy-Item -LiteralPath (Join-Path $pkg 'mods\ViceLink\rvas.json') -Destination (Join-Path $data 'rvas.json') -Force
    $cf = Join-Path $pkg 'mods\ViceLink\cloudflared.exe'
    if (Test-Path -LiteralPath $cf) { Copy-Item -LiteralPath $cf -Destination (Join-Path $data 'cloudflared.exe') -Force }
    # Files from a download carry a "from the internet" mark that can block them.
    Get-ChildItem -LiteralPath $mods -Filter 'ViceLink*' | Unblock-File
    Get-ChildItem -LiteralPath $data -File | Unblock-File
    Ok "Installed: mods\ViceLink.dll and mods\ViceLink\ (your settings, friends and character are kept)"

    $old = Join-Path $mods 'GotTwoApplesMP.dll'
    if (Test-Path -LiteralPath $old) {
        Warn "An older multiplayer mod is also installed (mods\GotTwoApplesMP.dll). Two multiplayer mods at once break each other."
        if (Ask "Turn the old one off? (it is renamed, not deleted)") {
            Rename-Item -LiteralPath $old -NewName 'GotTwoApplesMP.dll.off' -Force
            Ok "Old mod turned off (mods\GotTwoApplesMP.dll.off)"
            $script:problems--
        }
    }
}

# --- Checks -------------------------------------------------------------------------
Write-Host ""
Say "Checking..."
if (Test-Path -LiteralPath (Join-Path $mods 'ViceLink.dll')) { Ok "mods\ViceLink.dll is in place" } else { Bad "mods\ViceLink.dll is missing. If you installed it, your antivirus may have removed it: allow the launcher folder in Windows Security (LarpCity has 2b-Optional-Defender-Exclusion-RunAsAdmin.bat), then install again." }
if (Test-Path -LiteralPath (Join-Path $data 'rvas.json')) { Ok "mods\ViceLink\rvas.json is in place" } else { Bad "mods\ViceLink\rvas.json is missing: run this without 'check' to install" }

$vc = @((Join-Path $env:WINDIR 'System32\vcruntime140.dll'), (Join-Path $root 'bin\vcruntime140.dll'), (Join-Path $root 'vcruntime140.dll'))
if ($vc | Where-Object { Test-Path -LiteralPath $_ }) {
    Ok "Visual C++ runtime found"
} else {
    Bad "Visual C++ runtime missing. Install it from Microsoft: https://aka.ms/vs/17/release/vc_redist.x64.exe"
}

if ($launcher -eq 'LarpCity') {
    $launch = Join-Path $root 'bin\launch.ps1'
    if ((Test-Path -LiteralPath $launch) -and (Select-String -LiteralPath $launch -Pattern "^\s*\`$env:LARP_TRAINER\s*=\s*'1'" -Quiet)) {
        Ok "LarpCity lets mods read the controller (LARP_TRAINER)"
    } else {
        Warn "LARP_TRAINER is not on in bin\launch.ps1: the keyboard (F11) works, the controller combo (RB + D-pad Right) may not."
    }
    $play = Join-Path $root 'logs\play.log'
    if (Test-Path -LiteralPath $play) {
        $txt = Get-Content -LiteralPath $play -Raw -ErrorAction SilentlyContinue
        $when = (Get-Item -LiteralPath $play).LastWriteTime
        $dllTime = (Get-Item -LiteralPath (Join-Path $mods 'ViceLink.dll') -ErrorAction SilentlyContinue).LastWriteTime
        if ($txt -match 'larp\s+build (\S+)') { Say "LarpCity version: $($Matches[1])" }
        if ($txt -match 'Xbox Series master \(([0-9a-f]+)\)') {
            if ($Matches[1].StartsWith($BuildHash)) { Ok "Game version: the one Vice Link needs" }
            else { Bad "Your game version is not the one Vice Link needs (image $($Matches[1].Substring(0, 16))). Use the game files LarpCity or VODKA asks for." }
        }
        if ($dllTime -and $when -lt $dllTime) {
            Say "The game has not run since the install: start it once, then run this again with 'check'."
        } elseif ($txt -match 'Mod ViceLink loaded') {
            Ok "LarpCity loaded Vice Link on the last start"
        } else {
            Bad "LarpCity did NOT load Vice Link on the last start (logs\play.log). Is your LarpCity up to date? Send logs\play.log."
        }
    } else {
        Say "No logs\play.log yet: start the game once, then run this again with 'check'."
    }
}

$vl = Join-Path $data 'ViceLink.log'
if (Test-Path -LiteralPath $vl) {
    $lines = Get-Content -LiteralPath $vl -Tail 4000 -ErrorAction SilentlyContinue
    $start = $lines | Select-String -Pattern 'Vice Link .* starting' | Select-Object -Last 1
    if ($start) { Ok "Vice Link started: $($start.Line.Trim())" }
    $errs = $lines | Select-String -Pattern '\| (ERROR|WARN)' | Select-Object -Last 5
    if ($errs) {
        Say "Last warnings in mods\ViceLink\ViceLink.log:"
        $errs | ForEach-Object { Say "   $($_.Line.Trim())" }
    }
} elseif (-not $Check) {
    Say "Vice Link writes mods\ViceLink\ViceLink.log when the game starts."
} else {
    Bad "No mods\ViceLink\ViceLink.log: the mod never started. Check the lines above."
}

Write-Host ""
if ($problems -eq 0) {
    Write-Host "  All good. Start the game and press F11 (controller: RB + D-pad Right)." -ForegroundColor Green
} else {
    Write-Host "  $problems thing(s) to fix above." -ForegroundColor Yellow
}
Say "Still not working after playing once? Run:  Install-ViceLink.cmd check"
Say "and send mods\ViceLink\ViceLink.log (and logs\play.log for LarpCity)."
Write-Host ""
