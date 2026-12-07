<p align="center"><img src="packaging/icons/rustsweep.png" alt="" width="96"></p>

<h1 align="center">RustSweep</h1>

<p align="center">
  A native disk cleaner for Windows and macOS. One ~1 MB binary, no WebView, about 5 MB of RAM.<br>
  Everything it removes can be undone for 7 days.
</p>

<p align="center">
  <a href="https://github.com/tuancris/rustsweep/releases/latest"><b>Download the latest release</b></a> ·
  <a href="README.vi.md">Tiếng Việt</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

<p align="center"><img src="docs/screenshots/1-clean.png" alt="RustSweep Clean up screen" width="820"></p>

## Why RustSweep

- **Native, not a web page.** Win32 on Windows and AppKit on macOS, written in Rust. No Electron, no Tauri, no browser engine running in the background.
- **Fast.** Scans run in parallel on every core. On a developer laptop the Clean up scan finds ~10 GB of junk in under a second.
- **Safe by design.** Anything that is not a regenerable cache goes to a **restore bin** on the same drive first. The move is a rename, so even a 50 GB folder disappears instantly, and you can put it back for 7 days.
- **Explains itself.** Every row says what it is, why it was found and how sure RustSweep is. Risky items are never selected for you.
- **Scriptable.** The same engine ships as a command-line tool with `--json` output, so scripts and AI agents can dry-run before deleting anything.

## Install

| Platform | File |
| --- | --- |
| Windows 10/11 · x64 installer | `rustsweep-windows-x64-setup.exe` |
| Windows 10/11 · x64 portable | `rustsweep-windows-x64.exe` |
| macOS 11+ · Apple silicon and Intel | `rustsweep-macos-universal.dmg` |

**Windows.** The installer is per-user and needs no administrator rights. It offers English and Vietnamese. The executables are not code-signed yet, so SmartScreen may warn on first launch: choose **More info → Run anyway**.

**macOS.** Open the DMG and drag **RustSweep** into **Applications**. The app is ad-hoc signed and not notarized, so right-click it and choose **Open** the first time, or allow it in **System Settings → Privacy & Security**.

RustSweep checks GitHub Releases on start and tells you when a new version is out. On Windows it downloads the update, verifies its SHA-256 digest against GitHub and installs it in place.

## What it cleans

<table>
<tr>
<td width="50%"><img src="docs/screenshots/2-projects.png" alt="Dev projects"></td>
<td width="50%"><img src="docs/screenshots/4-leftovers.png" alt="Leftovers"></td>
</tr>
<tr>
<td><b>Dev projects.</b> <code>node_modules</code>, <code>target</code>, <code>.venv</code>, <code>build</code>, <code>.next</code>, <code>Pods</code>, <code>DerivedData</code> and more. A folder only counts when the matching project file sits next to it, and only projects not built for 30 days are selected.</td>
<td><b>Leftovers.</b> Folders in AppData, ProgramData or Application Support that match no installed app and have not changed for 60 days. Nothing is selected for you; each row shows its confidence.</td>
</tr>
<tr>
<td width="50%"><img src="docs/screenshots/5-disk.png" alt="Disk space"></td>
<td width="50%"><img src="docs/screenshots/6-restore.png" alt="Restore bin"></td>
</tr>
<tr>
<td><b>Disk space.</b> Drill into any drive or folder to see what takes the space. Memory use stays flat no matter how many files a drive holds.</td>
<td><b>Restore bin.</b> Removed items stay here for 7 days. Restore them with one click, or empty the bin when you are sure.</td>
</tr>
</table>

| Screen | What you get |
| --- | --- |
| **Clean up** | Temporary files, browser caches (sign-ins and history are kept), app caches, developer caches (npm, Yarn, pip, uv, Cargo, Gradle, Go, NuGet, Bun), shader caches, crash reports, logs, and the Recycle Bin or Trash |
| **Dev projects** | Rebuildable build output in your code folders, with type, last build and size |
| **Apps** | Installed apps with size, install date and last use, plus their uninstallers |
| **Leftovers** | Data folders left behind by uninstalled apps |
| **Disk space** | A drive and folder size map |
| **Restore bin** | Undo for everything RustSweep moved |

The interface follows the system language: English or Vietnamese. Set `RUSTSWEEP_LANG=en` or `vi` to override it.

## Safety

RustSweep is built around one rule: never delete something you cannot get back unless it rebuilds itself.

- **Regenerable caches** (temp files, browser and developer caches) are moved aside instantly and purged in the background.
- **Everything else** (leftovers, build folders, items you pick) goes to the restore bin for 7 days.
- **Hard limits.** Drive roots, `C:\Windows`, `Program Files`, `/System`, `/Library`, your Documents, Desktop, Pictures and similar folders are refused before anything is touched. Junctions and symbolic links are never followed.
- **Category folders stay.** Only their contents are removed, so apps never find a missing folder.
- **Last used** on Windows comes from the Start menu launch history (UserAssist), because Windows does not update file access times by default. `—` means Windows has no record.

## Command line

The app binary is also the CLI. Nothing is deleted without `--yes`.

```text
rustsweep scan [--json]                       list junk by category
rustsweep clean [--yes] [--only ID,ID]        remove junk (dry run without --yes)
rustsweep projects [PATH...] [--older-than DAYS] [--yes]
rustsweep apps [--json]                       installed apps with size and last use
rustsweep leftovers [--json]                  folders left behind by uninstalled apps
rustsweep disk PATH [--top N] [--json]        what takes the space
rustsweep bin [list | restore ID | empty --yes]
```

```console
$ rustsweep clean
[x]     2.6 GB  temp      Temporary files
[x]     1.9 GB  browsers  Browser caches
[x]     290 MB  apps      App caches
[x]     1.7 GB  dev       Developer caches
[x]     8.8 MB  shaders   Graphics shader caches
[ ]     3.3 GB  trash     Recycle Bin

6.5 GB selected, scanned in 604 ms.
Dry run. Add --yes to clean.
```

## Footprint

Measured on Windows 11 x64 with the release build:

| | RustSweep 0.1.0 |
| --- | ---: |
| Binary size | ~1 MB |
| Private memory, idle after the startup scan | 4.8 MB |
| Working set, idle after the startup scan | 26 MB |
| Clean up scan, ~10 GB of junk found | 0.65 s |
| Dev projects scan of a user folder, 16 build folders | 0.94 s |

Numbers vary by machine and by how warm the file system cache is.

## Build from source

Install Rust stable. On Windows you need the MSVC toolchain and Windows SDK; on macOS the Xcode Command Line Tools.

```sh
cargo test --locked
cargo run --locked             # the app
cargo run --locked -- scan     # the CLI
```

Releases are built by GitHub Actions when a `v*` tag is pushed: an Inno Setup installer and a portable EXE for Windows, and a Universal DMG for macOS, each with SHA-256 checksums.

```text
src/
  app.rs              view model shared by both interfaces
  junk.rs             cache and junk categories
  projects.rs         rebuildable build folders
  leftovers.rs        folders left by uninstalled apps
  disk.rs, walk.rs    parallel, memory-light directory walking
  quarantine.rs       restore bin
  safety.rs           paths RustSweep refuses to touch
  updates.rs          GitHub Releases update check
  cli.rs              command-line interface
  sys/                Windows and macOS system queries
  ui/win32.rs         Win32 / GDI interface
  ui/macos.rs         AppKit interface
packaging/            icons, Inno Setup script, DMG layout
```

## License

[MIT](LICENSE)
