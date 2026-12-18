@echo off
setlocal
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0Play-GTAVI-Xbox.ps1"
if errorlevel 1 pause
endlocal
