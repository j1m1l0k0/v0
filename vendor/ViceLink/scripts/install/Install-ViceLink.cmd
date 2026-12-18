@echo off
rem Vice Link installer: double-click it from the unpacked zip. "Install-ViceLink.cmd check" only checks.
setlocal
set "MODE="
if /i "%~1"=="check" set "MODE=-Check"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" %MODE%
echo.
pause
