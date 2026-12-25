# Cluttr

[Read the Cluttr user guide (PDF)](Cluttr-User-Guide.pdf) · [Download the PDF](https://github.com/hannsraaz/cluttr/raw/refs/heads/main/Cluttr-User-Guide.pdf)

[![Download Cluttr for Windows x64 (MSI)](installer/download.svg)](https://github.com/hannsraaz/cluttr/releases/latest/download/Cluttr-x64.msi)

[Latest release notes and SHA-256 checksum](https://github.com/hannsraaz/cluttr/releases/latest) · This installer is unsigned, so Windows may show an unknown publisher warning.

Cluttr is a Windows desktop app that sorts files locally by extension. It can organize an existing Downloads folder, watch for new files, and undo moves from History.

## Getting started

The guide walks through setup, previewing a sort, custom rules, monitoring and undo. Installers built with the guide also add **Cluttr User Guide** to the Windows Start menu.

Run the x64 MSI and choose **Set up Downloads** on the last screen. Cluttr sorts matching top-level files into Documents, Images, Videos, Audio, Archives, Installers and Code. It keeps both files on a name collision, starts at Windows sign-in and continues monitoring when you close the window.

Choose **Finish only** to configure your own rules later. Open **Organize** for a dry run, **Monitoring** to start or stop watchers, and **Settings** to change startup or tray behavior. Stop monitoring before undoing a move. Uninstalling Cluttr preserves settings and history.

## Development

Use a current stable Rust toolchain on Windows x64. For the GNU toolchain, put LLVM's `llvm-dlltool.exe` on PATH. The MSVC toolchain needs the Windows SDK and Visual C++ libraries.

```powershell
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo run -p cluttr
```

The development app shares the installed app's local data under `%LOCALAPPDATA%\Cluttr`. Use a disposable Windows account for first-run tests.

See the [installer guide](installer/README.md) for MSI builds, signing and deployment.
