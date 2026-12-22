@echo off
cd /d "%~dp0"
if not exist prophet.exe call "Build Prophet.cmd"
prophet.exe
if errorlevel 1 pause
