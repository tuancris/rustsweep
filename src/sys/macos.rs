//! macOS services: app bundles, Spotlight, Trash, volumes, HTTP.
//!
//! Objective-C calls go through objc2's `msg_send!`. Every public function
//! that touches Cocoa wraps its work in an autorelease pool because most of
//! them run on background threads.

use std::{
    ffi::{CStr, CString},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
};

use objc2::{
    class, msg_send,
    rc::{autoreleasepool, Retained},
    runtime::AnyObject,
};

use super::Location;
use crate::{
    apps::{App, Uninstall},
    i18n::tr,
    walk,
};

#[link(name = "AppKit", kind = "framework")]
extern "C" {}

// ----- Objective-C helpers ------------------------------------------------------

unsafe fn ns_string(value: &str) -> Retained<AnyObject> {
    let value = CString::new(value.replace('\0', "")).expect("NUL removed");
    msg_send![class!(NSString), stringWithUTF8String: value.as_ptr()]
}

/// Rust string from an `NSString`, or `None` for nil and non-strings.
unsafe fn rust_string(value: Option<&AnyObject>) -> Option<String> {
    let value = value?;
    let is_string: bool = msg_send![value, isKindOfClass: class!(NSString)];
    if !is_string {
        return None;
    }
    let ptr: *const std::ffi::c_char = msg_send![value, UTF8String];
    (!ptr.is_null()).then(|| CStr::from_ptr(ptr).to_string_lossy().into_owned())
}

unsafe fn file_url(path: &Path) -> Retained<AnyObject> {
    let path = ns_string(&path.to_string_lossy());
    msg_send![class!(NSURL), fileURLWithPath: &*path]
}

fn env(key: &str) -> Option<PathBuf> {
    std::env::var_os(key).map(PathBuf::from)
}

// ----- basics --------------------------------------------------------------------

pub fn prefers_vietnamese() -> bool {
    autoreleasepool(|_| unsafe {
        let languages: Retained<AnyObject> = msg_send![class!(NSLocale), preferredLanguages];
        let first: Option<Retained<AnyObject>> = msg_send![&*languages, firstObject];
        rust_string(first.as_deref()).is_some_and(|lang| lang.starts_with("vi"))
    })
}

pub fn home() -> PathBuf {
    env("HOME").unwrap_or_else(|| PathBuf::from("/Users/Shared"))
}

pub fn default_data_dir() -> PathBuf {
    home().join("Library").join("Application Support").join("RustSweep")
}

// ----- volumes -------------------------------------------------------------------

/// The nearest ancestor of `path` that exists (the path itself if it does).
fn existing(path: &Path) -> PathBuf {
    let mut probe = path.to_path_buf();
    while std::fs::symlink_metadata(&probe).is_err() {
        if !probe.pop() {
            return PathBuf::from("/");
        }
    }
    probe
}

fn device(path: &Path) -> Option<u64> {
    std::fs::metadata(existing(path)).ok().map(|m| m.dev())
}

/// The mount point holding `path`: the highest ancestor on the same device.
pub fn volume_root(path: &Path) -> PathBuf {
    let start = existing(path);
    let Some(dev) = device(&start) else {
        return PathBuf::from("/");
    };
    let mut root = start.clone();
    let mut probe = start;
    while probe.pop() {
        if device(&probe) == Some(dev) {
            root = probe.clone();
        } else {
            break;
        }
    }
    root
}

pub fn same_volume(a: &Path, b: &Path) -> bool {
    matches!((device(a), device(b)), (Some(x), Some(y)) if x == y)
}

/// Mounted volumes other than the startup disk.
pub fn volume_roots() -> Vec<PathBuf> {
    let boot = device(Path::new("/"));
    let Ok(entries) = std::fs::read_dir("/Volumes") else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            std::fs::metadata(p).is_ok_and(|m| m.is_dir() && Some(m.dev()) != boot)
        })
        .collect()
}

pub fn space(path: &Path) -> Option<(u64, u64)> {
    autoreleasepool(|_| unsafe {
        let manager: Retained<AnyObject> = msg_send![class!(NSFileManager), defaultManager];
        let path = ns_string(&existing(path).to_string_lossy());
        let attributes: Option<Retained<AnyObject>> = msg_send![
            &*manager, attributesOfFileSystemForPath: &*path,
            error: std::ptr::null_mut::<*mut AnyObject>()
        ];
        let attributes = attributes?;
        let number = |key: &str| -> Option<u64> {
            let key = ns_string(key);
            let value: Option<Retained<AnyObject>> = msg_send![&*attributes, objectForKey: &*key];
            let value = value?;
            Some(msg_send![&*value, unsignedLongLongValue])
        };
        Some((number("NSFileSystemSize")?, number("NSFileSystemFreeSize")?))
    })
}

pub fn locations() -> Vec<Location> {
    let mut list = Vec::new();
    let home = home();
    if let Some((total, free)) = space(&home) {
        list.push(Location {
            label: tr!("Your home folder", "Thư mục người dùng").into(),
            path: home,
            total,
            free,
        });
    }
    // The startup disk appears in /Volumes as a link to "/"; use its name.
    let boot = device(Path::new("/"));
    let boot_name = std::fs::read_dir("/Volumes")
        .ok()
        .and_then(|entries| {
            entries.flatten().find(|e| {
                std::fs::metadata(e.path()).is_ok_and(|m| Some(m.dev()) == boot)
            })
        })
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .unwrap_or_else(|| "Macintosh HD".into());
    if let Some((total, free)) = space(Path::new("/")) {
        list.push(Location {
            label: boot_name,
            path: PathBuf::from("/"),
            total,
            free,
        });
    }
    for root in volume_roots() {
        if let Some((total, free)) = space(&root) {
            let label = root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| root.display().to_string());
            list.push(Location {
                label,
                path: root,
                total,
                free,
            });
        }
    }
    list
}

// ----- Trash -----------------------------------------------------------------------

fn trash_items() -> Option<Vec<PathBuf>> {
    // Without Full Disk Access, listing ~/.Trash fails; the category is then hidden.
    let entries = std::fs::read_dir(home().join(".Trash")).ok()?;
    Some(
        entries
            .flatten()
            .filter(|e| e.file_name() != ".DS_Store")
            .map(|e| e.path())
            .collect(),
    )
}

pub fn trash_size() -> Option<(u64, u64)> {
    let items = trash_items()?;
    let totals = walk::sizes(&items, &AtomicBool::new(false));
    Some(
        totals
            .iter()
            .fold((0, 0), |(b, f), t| (b + t.bytes, f + t.files)),
    )
}

pub fn empty_trash() -> Result<(), String> {
    let items = trash_items().ok_or_else(|| {
        tr!(
            "RustSweep cannot read the Trash. Allow Full Disk Access in System Settings.",
            "RustSweep không đọc được Thùng rác. Hãy cấp quyền Full Disk Access trong System Settings."
        )
        .to_string()
    })?;
    let mut failed = 0;
    for item in items {
        failed += walk::remove(&item).failed;
    }
    if failed == 0 {
        Ok(())
    } else {
        Err(format!("{failed} {}", tr!("items could not be deleted.", "mục không xóa được.")))
    }
}

// ----- installed apps ----------------------------------------------------------------

fn app_bundles() -> Vec<PathBuf> {
    let mut bundles = Vec::new();
    let roots = [
        PathBuf::from("/Applications"),
        PathBuf::from("/Applications/Utilities"),
        home().join("Applications"),
    ];
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_app = path.extension().is_some_and(|e| e == "app");
            if is_app {
                bundles.push(path);
            } else if entry.file_type().is_ok_and(|t| t.is_dir()) && root.ends_with("Applications") {
                // One level of vendor folders, e.g. /Applications/Microsoft Office/…
                if let Ok(inner) = std::fs::read_dir(&path) {
                    bundles.extend(
                        inner
                            .flatten()
                            .map(|e| e.path())
                            .filter(|p| p.extension().is_some_and(|e| e == "app")),
                    );
                }
            }
        }
    }
    bundles.sort();
    bundles.dedup();
    bundles
}

unsafe fn info_string(bundle: &AnyObject, key: &str) -> Option<String> {
    let key = ns_string(key);
    let value: Option<Retained<AnyObject>> = msg_send![bundle, objectForInfoDictionaryKey: &*key];
    rust_string(value.as_deref()).filter(|s| !s.trim().is_empty())
}

/// Last launch time from Spotlight, in Unix seconds; 0 when unknown.
unsafe fn last_used(path: &Path) -> u64 {
    let url = file_url(path);
    let item: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSMetadataItem), alloc];
    let item: Option<Retained<AnyObject>> = msg_send![item, initWithURL: &*url];
    let Some(item) = item else { return 0 };
    let key = ns_string("kMDItemLastUsedDate");
    let date: Option<Retained<AnyObject>> = msg_send![&*item, valueForAttribute: &*key];
    let Some(date) = date else { return 0 };
    let is_date: bool = msg_send![&*date, isKindOfClass: class!(NSDate)];
    if !is_date {
        return 0;
    }
    let seconds: f64 = msg_send![&*date, timeIntervalSince1970];
    if seconds > 0.0 {
        seconds as u64
    } else {
        0
    }
}

pub fn installed_apps() -> Vec<App> {
    let mut apps = Vec::new();
    for path in app_bundles() {
        let app = autoreleasepool(|_| unsafe {
            let ns_path = ns_string(&path.to_string_lossy());
            let bundle: Option<Retained<AnyObject>> = msg_send![class!(NSBundle), bundleWithPath: &*ns_path];
            let bundle = bundle?;
            let id: Option<Retained<AnyObject>> = msg_send![&*bundle, bundleIdentifier];
            let id = rust_string(id.as_deref()).unwrap_or_default();
            if id.starts_with("com.apple.") {
                return None;
            }
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let name = info_string(&bundle, "CFBundleDisplayName")
                .or_else(|| info_string(&bundle, "CFBundleName"))
                .unwrap_or(stem);
            let meta = std::fs::metadata(&path).ok();
            let installed = meta
                .as_ref()
                .and_then(|m| m.created().or_else(|_| m.modified()).ok())
                .map(crate::util::unix)
                .unwrap_or(0);
            Some(App {
                name,
                publisher: id.clone(),
                version: info_string(&bundle, "CFBundleShortVersionString").unwrap_or_default(),
                location: Some(path.clone()),
                bytes: 0,
                installed,
                last_used: last_used(&path),
                uninstall: Uninstall::Bundle(path.clone()),
                ids: if id.is_empty() { Vec::new() } else { vec![id] },
            })
        });
        apps.extend(app);
    }
    apps
}

/// Bundle identifiers and names of running apps; they may live outside /Applications.
pub fn other_app_names() -> Vec<String> {
    autoreleasepool(|_| unsafe {
        let mut names = Vec::new();
        let workspace: Retained<AnyObject> = msg_send![class!(NSWorkspace), sharedWorkspace];
        let running: Retained<AnyObject> = msg_send![&*workspace, runningApplications];
        let count: usize = msg_send![&*running, count];
        for index in 0..count {
            let app: Retained<AnyObject> = msg_send![&*running, objectAtIndex: index];
            let id: Option<Retained<AnyObject>> = msg_send![&*app, bundleIdentifier];
            let name: Option<Retained<AnyObject>> = msg_send![&*app, localizedName];
            names.extend(rust_string(id.as_deref()));
            names.extend(rust_string(name.as_deref()));
        }
        names.retain(|n| n.len() >= 3);
        names.sort();
        names.dedup();
        names
    })
}

pub fn uninstall(app: &App) -> Result<String, String> {
    let Uninstall::Bundle(path) = &app.uninstall else {
        return Err(tr!("This app has no bundle to remove.", "Ứng dụng này không có gói để gỡ.").into());
    };
    crate::safety::check(path)?;
    let moved = autoreleasepool(|_| unsafe {
        let manager: Retained<AnyObject> = msg_send![class!(NSFileManager), defaultManager];
        let url = file_url(path);
        let ok: bool = msg_send![
            &*manager, trashItemAtURL: &*url,
            resultingItemURL: std::ptr::null_mut::<*mut AnyObject>(),
            error: std::ptr::null_mut::<*mut AnyObject>()
        ];
        ok
    });
    if !moved {
        // Apps installed by an administrator need Finder, which asks for a password.
        let script = format!(
            "tell application \"Finder\" to delete POSIX file \"{}\"",
            path.display().to_string().replace('\\', "\\\\").replace('"', "\\\"")
        );
        let finder = Command::new("/usr/bin/osascript").arg("-e").arg(script).status();
        if !finder.is_ok_and(|s| s.success()) || path.exists() {
            return Err(format!(
                "{} {}.",
                tr!("Could not move to the Trash:", "Không chuyển được vào Thùng rác:"),
                app.name
            ));
        }
    }
    Ok(format!(
        "{} {} {}",
        tr!("Moved", "Đã chuyển"),
        app.name,
        tr!("to the Trash.", "vào Thùng rác.")
    ))
}

// ----- shell -------------------------------------------------------------------

pub fn reveal(path: &Path) {
    let _ = Command::new("/usr/bin/open").arg("-R").arg(path).spawn();
}

pub fn open_url(url: &str) {
    let _ = Command::new("/usr/bin/open").arg(url).spawn();
}

// ----- HTTP and updates -------------------------------------------------------

pub fn http_get(url: &str, max: usize) -> Result<Vec<u8>, String> {
    if !url.starts_with("https://") {
        return Err("only https is supported".into());
    }
    let output = Command::new("/usr/bin/curl")
        .args(["-fsSL", "--max-time", "15", "--max-filesize"])
        .arg(max.to_string())
        .arg("-H")
        .arg(concat!("User-Agent: RustSweep/", env!("CARGO_PKG_VERSION")))
        .arg("-H")
        .arg("Accept: application/vnd.github+json")
        .arg(url)
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if message.is_empty() {
            tr!("No connection to GitHub", "Không kết nối được GitHub").into()
        } else {
            message
        });
    }
    if output.stdout.len() > max {
        return Err("response too large".into());
    }
    Ok(output.stdout)
}

/// The app bundle is replaced by dragging the new one from the disk image.
pub fn is_installed() -> bool {
    true
}

pub fn install_update(_update: &crate::updates::Update) -> Result<(), String> {
    Err(tr!(
        "Install the update from the downloaded disk image.",
        "Hãy cài bản cập nhật từ tệp DMG đã tải."
    )
    .into())
}

pub fn cleanup_after_update() {}
