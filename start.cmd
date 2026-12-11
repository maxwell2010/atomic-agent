@echo off
setlocal
if exist "%~dp0Atomic Agent.exe" (
  start "Atomic Agent" "%~dp0Atomic Agent.exe"
  exit /b 0
)
if exist "%~dp0Candy.exe" (
  start "Atomic Agent" "%~dp0Candy.exe"
  exit /b 0
)
echo Atomic Agent.exe is missing. Use the complete Windows release.
pause
exit /b 2
