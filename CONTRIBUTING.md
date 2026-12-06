# Contributing to RustDisk

Contributions, bug reports, and feature ideas are welcome!

## Development Setup

Requires Rust (`stable-x86_64-pc-windows-msvc`) and the Windows SDK (`rc.exe`).

```powershell
git clone https://github.com/Swibzy64/RustDisk.git
cd RustDisk
cargo test
cargo run --release
```

## Before Opening a Pull Request

1. Format your code with `cargo fmt`.
2. Ensure all tests pass with `cargo test`.
3. Verify `cargo build --release` succeeds cleanly.
