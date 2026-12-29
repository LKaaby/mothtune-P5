@echo off
title Mothtune Cloud Save Manager
setlocal
cd /d "%~dp0"
where py >nul 2>nul
if not errorlevel 1 (
  py -3 cloud_manager.py %*
) else (
  where python >nul 2>nul
  if errorlevel 1 (
    echo Python 3 was not found. Install it from https://www.python.org/downloads/ and run this file again.
    pause
    exit /b 1
  )
  python cloud_manager.py %*
)
if errorlevel 1 (
  echo.
  echo The Cloud Save Manager stopped with an error. Read the message above.
  pause
)
endlocal
