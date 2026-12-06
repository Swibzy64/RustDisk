@echo off
setlocal
cd /d "%~dp0"

if not exist "target\release\rustdisk.exe" (
    echo Building RustDisk for the first time, this takes a few minutes...
    cargo build --release
    if errorlevel 1 (
        echo.
        echo   Build failed. Make sure Rust is installed: https://rustup.rs
        pause
        exit /b 1
    )
)

start "" "target\release\rustdisk.exe" %*
exit /b 0
