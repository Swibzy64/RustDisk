<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="assets/logo-light.svg">
  <img alt="RustDisk" src="assets/logo-dark.svg" width="320">
</picture>

<h3>See what's eating your drive, in seconds.</h3>

Fast, free, open-source disk space analyzer for Windows — no administrator privileges required.

<p>
  <a href="#features">Features</a> ·
  <a href="#download">Download</a> ·
  <a href="#shortcuts">Shortcuts</a> ·
  <a href="#build-from-source">Build</a> ·
  <a href="#command-line">CLI</a>
</p>

<p>
  <a href="https://github.com/Swibzy64/RustDisk/releases/latest"><img src="https://img.shields.io/github/v/release/Swibzy64/RustDisk?label=download&color=2ea44f" alt="Download Latest Release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-3872B8" alt="MIT License"></a>
  <img src="https://img.shields.io/badge/platform-Windows-0078D6" alt="Windows">
  <a href="https://github.com/Swibzy64/RustDisk/actions/workflows/ci.yml"><img src="https://github.com/Swibzy64/RustDisk/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
</p>

</div>

---

**Free, open source, and yours to run.** Scan any drive or folder, explore storage with an interactive squarified treemap, and clean up large files safely via the Recycle Bin.

## Features

- **One-click drive switching** — **This PC** overview plus an always-visible top drive bar showing volume labels, usage bars, and free space for every connected drive
- **Win32 Fast + optional NTFS `$MFT` engine** — parallel `FindFirstFileExW` scanning by default (no admin needed), plus optional **MFT Admin** mode (`1–3s` raw NTFS `$MFT` drive scans)
- **Interactive squarified treemap** — proportional color-coded blocks with hover tooltips, click-to-select sync, double-click drill-down, right-click context menu, and tiny-item grouping
- **6 instant views** — **Folders**, **Largest**, **Types**, **Duplicates** (size + content hash), **Empty** folders, and **Search** (`Ctrl+F`)
- **Multi-select bulk cleanup** — check multiple files, duplicate copies, or empty folders and move them to the **Recycle Bin** in one click; toggle **Fast delete** (or hold `Shift+Del`) to skip confirmation
- **Windows integration** — one-click **"Scan with RustDisk"** Explorer right-click menu, persistent settings & window size, and automatic GitHub update notifications

## Download

1. Grab **`rustdisk.exe`** (or **`rustdisk-windows-x64.zip`**) from the [**Latest Release**](https://github.com/Swibzy64/RustDisk/releases/latest).
2. Double-click **`rustdisk.exe`** to launch — no installation or admin rights needed.

Or download straight to your Desktop with PowerShell:

```powershell
irm https://github.com/Swibzy64/RustDisk/releases/latest/download/rustdisk.exe -OutFile "$env:USERPROFILE\Desktop\RustDisk.exe"
```

## Shortcuts

<details>
<summary><strong>Keyboard & mouse shortcuts</strong></summary>

| Action | Shortcut |
|---|---|
| Go up one folder | `Backspace` |
| Back / Forward | `Alt + Left` / `Alt + Right` |
| Focus search | `Ctrl + F` |
| Rescan current folder/drive | `F5` |
| Delete selected item (Recycle Bin) | `Del` |
| Fast delete without prompt (Recycle Bin) | `Shift + Del` |
| Drill into folder / Open file | `Double-click` |
| Context menu (Open, Copy path, Delete) | `Right-click` |

</details>

## Build from Source

<details>
<summary><strong>Requirements & build commands</strong></summary>

Requires Rust with the MSVC toolchain (`rustup default stable-x86_64-pc-windows-msvc`) and the Windows SDK (`rc.exe` embeds `assets/rustdisk.ico` via `build.rs`).

```powershell
git clone https://github.com/Swibzy64/RustDisk.git
cd RustDisk
cargo build --release
```

Run tests:

```powershell
cargo test
```

Start in a specific folder:

```powershell
cargo run --release -- "D:\Games"
```

</details>

## Command Line

<details>
<summary><strong>Headless CLI usage</strong></summary>

```powershell
# List detected drives
cargo run -- --drives

# Print a headless scan report
cargo run -- --scan "C:\"

# Scan and search by name
cargo run -- --scan "C:\Users" --find ".iso"
```

</details>

## How It Works

<details>
<summary><strong>Architecture overview</strong></summary>

- `scanner::scan` uses direct Win32 `FindFirstFileExW` (`FindExInfoBasic` + `FIND_FIRST_EX_LARGE_FETCH`) with `rayon` parallelism, or `ntfs::try_scan_ntfs` to read the raw `$MFT` sequentially when elevated
- Directory totals are rolled up bottom-up in a single linear pass by depth bucket, and file/folder lists are sorted in parallel
- Duplicate detection filters by exact size, 4 KB head+tail quick hash, full streaming 128-bit hash, and byte-for-byte confirmation
- The GUI uses `eframe`/`egui` with virtualized list rendering (`ScrollArea::show_rows`) and a squarified treemap layout

</details>

## Compatibility

| Requirement | Details |
|---|---|
| Operating System | Windows 10 / Windows 11 (x64) |
| Filesystems | NTFS, FAT32, exFAT, network & removable drives |
| Privileges | Standard user — **no administrator rights required** |
| Deletion | Safe move to the Windows **Recycle Bin** |

## Help

[Releases](https://github.com/Swibzy64/RustDisk/releases) · [Report a bug](https://github.com/Swibzy64/RustDisk/issues/new) · [How it works](#how-it-works) · [Contribute](CONTRIBUTING.md) · [Security](SECURITY.md) · [MIT License](LICENSE)
