@echo off
rem Rebuilds prophet.exe from the Rust source in this folder.
cd /d "%~dp0"
where cargo >nul 2>nul || (echo Rust is not installed. Get it from https://rustup.rs & pause & exit /b 1)
set RUSTFLAGS=-C target-cpu=x86-64-v3
cargo build --release || (pause & exit /b 1)
copy /y target\release\prophet.exe prophet.exe
