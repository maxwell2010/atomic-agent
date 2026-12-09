@echo off
setlocal
if not exist "%~dp0Atomic Agent.exe" (
  echo Atomic Agent.exe is missing. Build tools\launcher\build.ps1 or use the complete Windows release.
  pause
  exit /b 2
)
start "Atomic Agent" "%~dp0Atomic Agent.exe"
