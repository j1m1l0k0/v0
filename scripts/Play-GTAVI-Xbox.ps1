$ErrorActionPreference = 'Stop'

$packageName = 'RockstarGamesInc.28872443D20A7'
$packageFamily = 'RockstarGamesInc.28872443D20A7_k2ss7vbb13xte'
$appId = 'GTAO'
$exe = Join-Path $PSScriptRoot 'game_scarlett_master.exe'
$env:LARP_CONSOLE = 'series-s'

if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
    Write-Host "Executavel nao encontrado: $exe" -ForegroundColor Red
    exit 1
}
if (-not (Get-AppxPackage -Name $packageName -ErrorAction SilentlyContinue)) {
    Write-Host "Pacote $packageName nao registrado. Registre o appxmanifest.xml antes de jogar." -ForegroundColor Red
    exit 1
}

Invoke-CommandInDesktopPackage -PackageFamilyName $packageFamily -AppId $appId -Command $exe
Start-Sleep -Seconds 2

$game = @(Get-Process -Name 'game_scarlett_master' -ErrorAction SilentlyContinue)
if ($game.Count -eq 0) {
    Write-Host 'O jogo nao iniciou. Verifique se o Developer Mode e o pacote continuam ativos.' -ForegroundColor Red
    exit 1
}

$latest = $game | Select-Object -Last 1
Write-Host "GTA VI iniciado com identidade de pacote (PID $($latest.Id))."
