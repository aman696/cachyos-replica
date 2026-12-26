@echo off
setlocal
if not defined XDG_DATA_HOME set "XDG_DATA_HOME=F:\AI\kestrel-data"
set "EXE=%~dp0..\tui\target\release\kestrel.exe"
if not exist "%EXE%" (
    echo kestrel.exe not built yet. Run: cargo build --release --offline --manifest-path "%~dp0..\tui\Cargo.toml" 1>&2
    exit /b 1
)
"%EXE%" %*
