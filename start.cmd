@echo off
setlocal
if exist "%~dp0Candy.exe" (
  start "Candy" "%~dp0Candy.exe"
  exit /b 0
)
if not exist "%~dp0Atomic Agent.exe" (
  echo Atomic Agent.exe is missing. Build tools\launcher\build.ps1 or use the complete Windows release.
  pause
  exit /b 2
)
start "Atomic Agent" "%~dp0Atomic Agent.exe"
