@echo off
rem Double-click to build Mothtune for Windows (see build-windows.ps1).
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0build-windows.ps1"
echo.
pause
