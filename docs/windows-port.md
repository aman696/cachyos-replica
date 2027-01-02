# Windows Port Handoff (`feature/windows-port`)

> **Merged into `feature/windows`:** the actual cross-platform layer implemented across the codebase is **`tui/src/sys.rs`**. The earlier `tui/src/platform.rs` stub was removed on merge to avoid duplicating `sys.rs`.

Read `AGENTS.md` first. This branch starts the native Windows (`kestrel.exe`) port without touching `main`.

## Goal
Build a working native Windows `kestrel.exe` so the owner (Aman) can **chat with the abliterated and normal models on Windows** (TUI and `kestrel gui`, plus memory, dossiers, skills including GitHub/folder add, packs, `/goal`, `/sure`, `/learn`, and web search) talking to a local loopback HTTP engine (`127.0.0.1:8095` — Strata Windows or `llama-server.exe`).

**Do NOT spend time porting Linux-only features** — gate them behind `#[cfg(unix)]` with clean Windows stubs/messages:
- KVM / dark-web / Tor Browser VMs (`harness/research.rs`, `gui/tor/`)
- Hyprland computer use (`mcp/desktop/focus.rs`, `mcp/desktop/ocr.rs`, `computer-use-linux`)
- ALSA microphone capture (`voice/mic.rs`)
- `systemd-run` memory fuse (`agent/memory_limit.rs`) and headless `look_at` service (`vision/service.rs`)

Keep zero new direct crates unless strictly unavoidable (`AGENTS.md` bans `tokio`, `reqwest`, `serde`, `toml`, vector/ONNX crates).

## Already done on this branch
- Added **`tui/src/platform.rs`** (wired into `tui/src/main.rs`) with cross-platform helpers (tested on Linux: `platform::` 2/2 passed, 0 warnings):
  - `open_private`, `create_private_new`, `create_private_dir`
  - `set_mode`, `clear_exec`, `is_executable_file`
  - `own_process_group`, `kill_tree`
  - `data_dir` (`XDG_DATA_HOME` / `~/.local/share/kestrel` on Unix; `%LOCALAPPDATA%\kestrel` on Windows)
  - `shell_command` (`bash -c` vs `cmd /C`), `open_external` (`xdg-open` vs `cmd /C start ""`)
  - `read_at` (`FileExt::read_at` vs `FileExt::seek_read`)
  - `IS_WINDOWS`

## First steps on Windows (PowerShell)
```powershell
git fetch origin
git checkout feature/windows-port
winget install Rustlang.Rustup Git.Git LLVM.LLVM
rustup default stable-msvc
cargo check --manifest-path tui\Cargo.toml
```
Use the compiler errors from `cargo check` as your worklist; fix file-by-file, re-checking until it compiles cleanly, then `cargo build --release --manifest-path tui\Cargo.toml`.

## Known Unix-only worklist (from Linux audit)

### 1. POSIX `extern "C"` blocks (17 sites)
| File | Symbols | Windows replacement |
|---|---|---|
| `main.rs` | `signal` | `#[cfg(unix)]` (or minimal `SetConsoleCtrlHandler` on Windows) |
| `gui/mod.rs` | `poll`, `tcgetpgrp`, `getpgrp` | `#[cfg(unix)]` (plain sleep / stdin line loop on Windows) |
| `gui/tor/program.rs` | `kill` | `#[cfg(unix)]` (stub: Tor VM unavailable on Windows) |
| `harness/research.rs` | `kill` | `#[cfg(unix)]` (stub: VM unavailable on Windows) |
| `voice/mic.rs` | `snd_lib_error_set_local` | `#[cfg(unix)]` (no-op on Windows) |
| `syntax.rs` | `malloc`, `calloc`, `realloc`, `free`, `malloc_usable_size` | `#[cfg(unix)]` (track sizes or use standard allocation on Windows) |
| `engine/stop.rs` | `kill` | `platform::kill_tree` |
| `engine/keep.rs` | `setsid` | `#[cfg(unix)]` |
| `engine/sharing.rs` | `flock` | `#[cfg(unix)]` (lockfile / `create_new` on Windows) |
| `schedule/runs.rs` | `flock` | `#[cfg(unix)]` |
| `schedule/times.rs` | `tzset`, `localtime_r`, `mktime`, `timegm` | `_localtime64_s`, `_mkgmtime64`, `mktime` (or `#[cfg(unix)]` stub if schedules aren't needed first) |
| `mcp/server.rs` | `kill` | `platform::kill_tree` |
| `web/javascript.rs` | `kill` | `platform::kill_tree` |
| `agent/pty/procs.rs`, `agent/pty/session.rs` | `kill`, `poll` | `#[cfg(unix)]` (disable PTY tool on Windows) |
| `pdf.rs` | `waitid` | `try_wait` on Windows |

### 2. `std::os::unix` imports (72 files total)
Grouped by trait:
- `PermissionsExt` (28 files) → `platform::{set_mode, clear_exec, is_executable_file}` (or `#[cfg(unix)]` in tests)
- `std::os::unix::fs::symlink` (27 files, mostly tests) → `#[cfg(unix)]` on Unix-only symlink tests
- `CommandExt` (16 files) → `platform::own_process_group`
- `UnixStream` / `UnixListener` (5 files: `gui/tor/`, `vision/ocr.rs`) → `#[cfg(unix)]`
- `OsStrExt` (4 files: `skills/`, `attach.rs`, `clipboard.rs`) → UTF-8 lossy / `as_encoded_bytes()`
- `OpenOptionsExt` (2 files) → `platform::{open_private, create_private_new}`
- `DirBuilderExt` (1 file) → `platform::create_private_dir`
- `FileExt` (1 file: `opener.rs`) → `platform::read_at`
- `MetadataExt` (1 file: `opener.rs`) → portable `modified()` fallback

Full file list:
```
agent/file_tools.rs  agent/inside.rs       agent/memory_limit.rs  agent/private.rs
agent/shell.rs       agent/spill.rs        agent/symbols/tests.rs attach.rs
clipboard.rs         engine/fakes.rs       engine/keep.rs         engine/launch.rs
engine/models.rs     engine/running.rs     engine/sharing.rs      engine/stop.rs
engine/switch.rs     footprint/store.rs    footprint/tests.rs     gui/artifacts.rs
gui/artifacts/disk.rs gui/artifacts/tests.rs gui/mod.rs           gui/tests.rs
gui/tor/input.rs     gui/tor/program.rs    gui/tor/rfb.rs         gui/tor/stream.rs
gui/tor/tests.rs     gui/uploads.rs        handoff.rs             learn/cases.rs
learn/tests.rs       main.rs               mcp/desktop/focus.rs   mcp/desktop/pointer.rs
mcp/mod.rs           mcp/server.rs         memory/chats.rs        memory/dossiers.rs
memory/embedder.rs   memory/index.rs       memory/made.rs         memory/store.rs
opener.rs            pdf.rs                schedule/config.rs     schedule/config/tests.rs
schedule/inbox.rs    schedule/runs.rs      schedule/runs_tests.rs settings/find.rs
settings/setup.rs    settings/setup_tests.rs skills/add.rs        skills/find.rs
skills/state.rs      skills/tests.rs       trash.rs               turn/research.rs
turn/restricted.rs   turn/sure/copies.rs   turn/testutil.rs       turn/trial.rs
undo.rs              vision/crop.rs        vision/draw.rs         vision/mod.rs
vision/ocr.rs        vision/service.rs     web/javascript.rs      web/search.rs
```

### 3. Windows-specific behavior tweaks
- **`gui/mod.rs`**: add `zen.exe`, `firefox.exe`, `chrome.exe`, `msedge.exe`, `brave.exe` to `BROWSERS`, and fall back to `platform::open_external`.
- **`engine/`**: allow connecting to an already-running local HTTP engine (`127.0.0.1:8095`) on Windows without `/proc` checks or Linux `strata-linux` path assumptions.
- **`clipboard.rs`**: use `clip.exe` / PowerShell `Get-Clipboard` on Windows.
- **`agent/private.rs` & `agent/shell.rs`**: preserve safety rules; use `platform::shell_command` and handle Windows paths (`\`, drive letters) cleanly.
- **`cli.rs`**: default `computer_use` to `false` on Windows.

## Important rule
- Keep Linux behavior **100% unchanged**. After your Windows edits compile and work, do **not** merge into `main` without Aman's OK and make sure `cargo test --offline` still passes on Linux.
- Remember `kestrel gui` now opens the browser directly (`open_browser` in `gui/mod.rs`) and still uses the private `Doorway` file so `#c=CODE` never appears in process `argv`.

## 4. Seamless OS-wide integration on Windows (requested by Aman)
Make `kestrel.exe` feel built into Windows rather than a script you have to hunt down:

1. **Global `PATH` & single binary (`kestrel` from anywhere):**
   - Install `kestrel.exe` to `%LOCALAPPDATA%\Programs\kestrel\kestrel.exe` and add that folder to the **user** `PATH` (no admin needed), so `kestrel`, `kestrel gui`, and `kestrel abl gui` work from any PowerShell, cmd, or Windows Terminal window.
2. **Global hotkey + system tray / background launch (optional, small wrapper or PowerShell/AHK):**
   - Register a shortcut (e.g. `Win+Alt+K` or `Ctrl+Shift+K`) that focuses the running `kestrel gui` browser window (or starts `kestrel gui` hidden with no flashing console window — `windows_subsystem = "windows"` for a GUI launcher or `Start-Process -WindowStyle Hidden`).
   - Add a **Start Menu shortcut** (`%APPDATA%\Microsoft\Windows\Start Menu\Programs\Kestrel.lnk`) so it shows up in Windows Search (`Win` → `kestrel`).
   - Optional auto-start on login via `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup` (off by default; ask Aman before enabling).
3. **Browser & window handling on Windows:**
   - Launch `kestrel gui` directly via `%ProgramFiles%` / `PATH` browser (`zen.exe`, `firefox.exe`, `chrome.exe`, `msedge.exe`, `brave.exe`), falling back to `platform::open_external` (`cmd /C start ""`). Still pass only the private `Doorway` file (`%LOCALAPPDATA%\Temp\kestrel-*.html`, deleted on exit) so `#c=CODE` never leaks in command lines.
   - Reuse the existing open tab/window if possible, and open `--app=<url>` mode only if requested (Chromium/Edge) so Kestrel can feel like a dedicated app window.
4. **Native clipboard, notifications & Explorer integration:**
   - **Clipboard:** wire `clipboard.rs` to `clip.exe` / PowerShell `Get-Clipboard` (and `Set-Clipboard -AsHtml` / plain text) so `/copy`, `/handoff`, and paste work anywhere across Windows.
   - **Notifications:** show a lightweight Windows toast notification when a long task finishes or needs approval while Kestrel isn't focused (only when user isn't looking at the window).
   - **Explorer "Open with Kestrel" (optional user-level registry key under `HKCU\Software\Classes\Directory\shell\Kestrel`):** right-click any folder to launch `kestrel` rooted there (no admin rights required; ask Aman before adding).
5. **Paths & engine ergonomics:**
   - Use `platform::data_dir()` (`%LOCALAPPDATA%\kestrel`) for chats, memory, dossiers, skills, packs, and `models.toml`.
   - Accept both `/` and `\` paths cleanly (including drag-and-drop paths with quotes/spaces in Windows Terminal and `kestrel gui`).
   - Auto-connect to an already-running local engine on `127.0.0.1:8095` (Strata Windows or `llama-server.exe`) so switching between normal and abliterated models works from anywhere with zero WSL2 overhead.

