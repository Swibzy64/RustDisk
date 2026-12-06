# RustDisk

A fast, free, open-source disk space analyzer for Windows written in Rust — inspired by WizTree, without requiring administrator privileges. Scan a drive, explore what is using your storage with an interactive squarified treemap, and clean up safely.

## Features

- **Easy drive switching** — **This PC** overview plus an always-visible top drive bar showing volume labels, usage bars, and free space for every connected drive; click any drive to switch and scan immediately
- **Fast parallel scanning** — uses `rayon` across all CPU cores with live `files / bytes / time` progress and one-click **Cancel**
- **Interactive squarified treemap** — proportional color-coded blocks with hover tooltips, click-to-select sync, double-click to drill into folders or reveal files, right-click context menu, and automatic grouping of tiny trailing files
- **4 breakdown tabs**
  - **Folders** — sorted largest-first with size share bars and percentages
  - **Largest files** — top 500 largest files in the scan
  - **File types** — total size and file count per extension (`.mp4`, `.iso`, …)
  - **Search** — instant name search (`Ctrl+F`) sorted by size (up to 2,000 results)
- **Fast & safe cleanup** — moves files and folders to the Windows **Recycle Bin** on a background thread and updates folder sizes and treemap blocks live; toggle **Fast delete** (or hold `Shift+Del`) to skip the confirmation prompt
- **Smooth navigation** — **Back (`Alt+Left`)**, **Forward (`Alt+Right`)**, **Up (`Backspace`)**, **Rescan (`F5`)**, clickable breadcrumbs, and **Export CSV**
- **No console window** — release builds use `windows_subsystem = "windows"`

## Download & Run

Download the latest `rustdisk.exe` (or `.zip`) from the **Releases** page and run it directly — no installation or admin rights required.

## Build from Source

Requires Rust with the MSVC toolchain (`rustup default stable-x86_64-pc-windows-msvc`) and the Windows SDK (`rc.exe` is used by `build.rs` to embed `assets/rustdisk.ico`).

```powershell
git clone <your-repo-url>
cd rustdisk
cargo build --release
```

The compiled executable will be at `target\release\rustdisk.exe`. You can also run `RustDisk.cmd` to build on first launch and start the GUI.

Run a specific folder directly:

```powershell
cargo run --release -- "D:\Games"
```

Run the test suite:

```powershell
cargo test
```

## Command Line

When built with console output (e.g., via `cargo run`):

```powershell
# List detected drives
cargo run -- --drives

# Print a headless scan report
cargo run -- --scan "C:\"

# Scan and search by name
cargo run -- --scan "C:\Users" --find ".iso"
```

## How It Works

- `scanner::scan` walks directories in parallel via `std::fs::read_dir` + `rayon`, skipping symlinks and NTFS junctions to avoid cycles and double counting
- Directory sizes are rolled up bottom-up in a single linear pass by depth bucket, and file/folder lists are sorted in parallel
- The finished index stays in RAM so tab switching, folder drill-down, search, and live deletion updates are instantaneous
- The GUI uses `eframe`/`egui` with virtualized scrolling (`ScrollArea::show_rows`) and a squarified treemap layout

## Difference from WizTree

WizTree reads the raw NTFS Master File Table (`\\.\C:`), which scans an entire NTFS drive in a few seconds but requires **Administrator privileges** and NTFS-only parsing. RustDisk uses standard parallel filesystem APIs instead, so it works on any filesystem without elevation.

## License

Licensed under the [MIT License](LICENSE).
