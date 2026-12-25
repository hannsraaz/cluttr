# Cluttr for Windows

Run the x64 MSI from the dist folder. Close any running copy of Cluttr first, including the tray copy. Setup adds Cluttr to your Start menu. Select **Create a desktop shortcut** if you also want one on your desktop.

Choose **Set up Downloads** on the final installer screen or on the Organize page. Cluttr uses the Windows Downloads folder, including a redirected location. It sorts matching top-level files into Documents, Images, Videos, Audio, Archives, Installers and Code, renames incoming duplicates, then watches for changes. History lets you undo individual moves. To avoid sorting a restored file again, stop monitoring before undoing it.

Setup enables Windows sign-in startup, automatic monitoring, minimize to tray and close to tray. Change these in Settings. **Finish only** and silent installs leave setup for later. If you already have rules or folders configured, Cluttr keeps them.

The app installs in `%LOCALAPPDATA%\Programs\Cluttr`. To uninstall, quit Cluttr from its tray menu, then choose Cluttr in Windows Settings → Apps → Installed apps → Uninstall. Your rules, settings and move history remain in `%LOCALAPPDATA%\Cluttr`. Uninstalling does not undo any file moves.

## Command line

Run these commands from the workspace root. Omit DESKTOPSHORTCUT=1 for the default installation.

```powershell
msiexec.exe /i "dist\Cluttr-0.2.1-x64.msi" DESKTOPSHORTCUT=1 /quiet /norestart
msiexec.exe /x "dist\Cluttr-0.2.1-x64.msi" /quiet /norestart
```

## Rebuild

Use PowerShell 7 on Windows, the workspace Rust toolchain and the .NET 6 runtime. Run `./installer/Build.ps1` from the repository root. The script builds the locked release, verifies the WiX 4.0.6 NuGet package, generates the multi-resolution icon and embeds it into a staged copy of Cluttr. It writes an unsigned MSI to dist. Keep the UpgradeCode stable and increase the workspace version before publishing an upgrade.

## Publish a stable release

Update the workspace version in Cargo.toml, run `cargo check --workspace` to refresh Cargo.lock, and commit both files on main. Push main, then tag that commit. For example, for version 0.3.0, use these commands.

```powershell
git tag -a v0.3.0 -m "Cluttr v0.3.0"
git push origin v0.3.0
```

Only pushes of stable `vMAJOR.MINOR.PATCH` tags matching Cargo.toml can publish. Main pushes and manual workflow runs only build and test. The tag must be newer than the latest release. The workflow uses GitHub's built-in token. Only the publishing job gets write access.

After Windows tests pass, the workflow uploads the same unsigned MSI under a versioned name and as `Cluttr-x64.msi` for the permanent README link. It verifies both SHA-256 digests before publishing the draft as latest. If an upload fails, inspect and discard the incomplete draft before rerunning the failed job. Never move a published tag.

## Authenticode signing

Use PowerShell 7.2 or later on x64 Windows. Run from the workspace root.

- `./installer/Build.ps1` keeps the original unsigned MSI workflow.
- `./installer/Build.ps1 -TestSign` generates a temporary nonexportable test key in CurrentUser\My and removes it in the cleanup step. The files under `dist/test-signed` are for local testing only. The PEM contains the public certificate. Verification uses osslsigncode with that certificate for this check only. Windows will still report an untrusted root. Do not install the certificate as a trusted root.
- `./installer/Build.ps1 -Thumbprint <40-hex-digit-thumbprint>` builds a production release in `dist/signed`. Add `-MachineStore` for LocalMachine\My. Use `-TimestampUrl` to select a different RFC 3161 server. The default is DigiCert. Production builds require a valid Windows chain, the specified signer and a verified timestamp on each output.

Find available certificates with `Get-ChildItem Cert:\CurrentUser\My -CodeSigningCert | Select-Object Subject, Thumbprint, NotAfter, HasPrivateKey`. The certificate needs a private key accessible to SignTool through Windows. Connect the issuing provider's token and install its middleware first if required. Do not put PINs or private keys in the repository.

The build signs the staged executable after embedding its icon, packages that executable with WiX and signs the finished MSI. Both signatures use SHA-256. The thumbprint identifies the certificate. SignTool is resolved from PATH or downloaded from a hash-pinned Windows SDK NuGet package. The test verifier is also hash-pinned. Only distribute the production outputs after a successful build.
