# Changelog

## 0.1.0

- Native disk cleaner for Windows (Win32) and macOS (AppKit) in a single small binary, with English and Vietnamese interfaces that follow the system language (`RUSTSWEEP_LANG=en|vi` overrides it).
- Clean up: temporary files, browser caches (sign-ins and history stay), app caches, developer caches (npm, Yarn, pip, uv, Cargo, Gradle, Go, NuGet, Bun), shader caches, crash reports, logs and the Recycle Bin or Trash. Category folders are kept and only their contents are removed.
- Dev projects: find rebuildable folders such as `node_modules`, `target`, `.venv`, `build`, `.next`, `Pods` and `DerivedData`, only when the matching project file sits next to them, and remove those not built for a chosen number of days.
- Apps: installed applications with size and last use, and their uninstallers.
- Leftovers: folders left behind by uninstalled apps, reported cautiously (untouched for 60 days, never selected by default).
- Disk space: a memory-light map of which folders and files take the space on a drive.
- Restore bin: leftovers and hand-picked items are moved instantly on the same volume and can be restored for 7 days; regenerable caches are purged in the background so the window never waits for the disk.
- Safety checks refuse drive roots, operating-system folders and protected user folders before anything is moved or deleted.
- Command line: `scan`, `clean`, `projects`, `apps`, `leftovers`, `disk` and `bin`, with `--json` output for scripts and AI agents; nothing is deleted without `--yes`.
- Checks GitHub Releases for updates; on Windows the update is verified against GitHub's SHA-256 digest and installed in place.
- Windows x64 installer and portable executable, and a macOS Universal disk image.
