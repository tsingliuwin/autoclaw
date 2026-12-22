@echo off
rem Installs the AutoClaw command on Windows through the npm package, which
rem brings the executable for this platform. Run in cmd or PowerShell:
rem   install.bat
rem Node.js and npm are needed for the installation only; AutoClaw itself
rem does not use them.
where npm >nul 2>nul
if errorlevel 1 (
  echo npm was not found. Install Node.js from https://nodejs.org first,
  echo or download the executable from the releases page:
  echo   https://github.com/tsingliuwin/autoclaw/releases
  pause
  exit /b 1
)
call npm install -g autoclaw
if errorlevel 1 (
  echo.
  echo The installation failed. See the messages above.
  pause
  exit /b 1
)
echo.
echo ============================================
echo   AutoClaw installed
echo ============================================
echo.
echo To configure, run:
echo   autoclaw setup
echo.
echo To use, run:
echo   autoclaw
echo.
pause
