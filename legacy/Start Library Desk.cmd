@echo off
setlocal
cd /d "%~dp0"
if not exist ".venv\Scripts\python.exe" (
    echo Set up the project environment using the Windows steps in README.md.
    pause
    exit /b 1
)
".venv\Scripts\python.exe" -m library_desk
if errorlevel 1 pause
