//! Regenerable junk: temporary files, browser and app caches, developer
//! caches, logs, crash reports and the trash.
//!
//! Each category lists folders whose *contents* may be removed. The folder
//! itself stays so running apps keep a valid path. Paths claimed by an earlier
//! category are skipped by later ones, so nothing is counted twice.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

use crate::{i18n::tr, util, walk};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Files,
    /// The operating system's trash or Recycle Bin.
    Trash,
}

pub struct Category {
    pub id: &'static str,
    pub name: &'static str,
    pub detail: &'static str,
    pub kind: Kind,
    pub default_on: bool,
    pub items: Vec<PathBuf>,
    pub bytes: u64,
    pub files: u64,
}

struct Source {
    dir: PathBuf,
    /// Skip entries changed within this many seconds.
    min_age: u64,
    /// Entry names to leave alone.
    keep: &'static [&'static str],
}

fn source(dir: PathBuf) -> Source {
    Source {
        dir,
        min_age: 0,
        keep: &[],
    }
}

struct Plan {
    id: &'static str,
    name: &'static str,
    detail: &'static str,
    kind: Kind,
    default_on: bool,
    sources: Vec<Source>,
}

fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key).map(PathBuf::from)
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default()
}

const CHROMIUM_CACHES: &[&str] = &["Cache", "Code Cache", "GPUCache", "DawnCache", "DawnGraphiteCache", "DawnWebGPUCache", "GraphiteDawnCache"];
const CHROMIUM_SHARED: &[&str] = &["ShaderCache", "GrShaderCache", "GraphiteDawnCache", "component_crx_cache"];

/// Cache folders of every profile under a Chromium "User Data" folder.
fn chromium(user_data: &Path, sources: &mut Vec<Source>) {
    if !user_data.is_dir() {
        return;
    }
    for name in CHROMIUM_SHARED {
        sources.push(source(user_data.join(name)));
    }
    for profile in subdirs(user_data) {
        if profile.join("Preferences").is_file() {
            for name in CHROMIUM_CACHES {
                sources.push(source(profile.join(name)));
            }
        }
    }
}

/// Electron apps (Discord, Slack, Teams, VS Code…) keep Chromium caches in
/// their data folder next to "Local Storage" or "Preferences".
fn electron(parent: &Path, sources: &mut Vec<Source>) {
    for app in subdirs(parent) {
        let fingerprint = app.join("Local Storage").is_dir() || app.join("Preferences").is_file();
        if !fingerprint {
            continue;
        }
        for name in CHROMIUM_CACHES {
            let dir = app.join(name);
            if dir.is_dir() {
                sources.push(source(dir));
            }
        }
        // VS Code and its forks also keep downloaded extension packages.
        let cached = app.join("CachedExtensionVSIXs");
        if cached.is_dir() {
            sources.push(source(cached));
        }
    }
}

fn firefox(profiles: &Path, sources: &mut Vec<Source>) {
    for profile in subdirs(profiles) {
        sources.push(source(profile.join("cache2")));
        sources.push(source(profile.join("startupCache")));
    }
}

#[cfg(windows)]
fn plans() -> Vec<Plan> {
    let home = crate::sys::home();
    let local = env_path("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData").join("Local"));
    let roaming = env_path("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"));

    let mut dev = Vec::new();
    for dir in [
        local.join("npm-cache"),
        roaming.join("npm-cache"),
        local.join("Yarn").join("Cache"),
        local.join("pip").join("Cache"),
        local.join("pypoetry").join("Cache"),
        local.join("uv").join("cache"),
        local.join("go-build"),
        local.join("NuGet").join("v3-cache"),
        local.join("NuGet").join("plugins-cache"),
        local.join("deno"),
        home.join(".cargo").join("registry").join("cache"),
        home.join(".gradle").join("caches"),
        home.join(".bun").join("install").join("cache"),
    ] {
        dev.push(source(dir));
    }

    let mut browsers = Vec::new();
    for vendor in [
        ["Google", "Chrome"],
        ["Google", "Chrome Beta"],
        ["Microsoft", "Edge"],
        ["BraveSoftware", "Brave-Browser"],
        ["Vivaldi", ""],
        ["Chromium", ""],
        ["Yandex", "YandexBrowser"],
        ["CocCoc", "Browser"],
    ] {
        let mut base = local.join(vendor[0]);
        if !vendor[1].is_empty() {
            base = base.join(vendor[1]);
        }
        chromium(&base.join("User Data"), &mut browsers);
    }
    for opera in ["Opera Stable", "Opera GX Stable"] {
        let dir = local.join("Opera Software").join(opera);
        for name in CHROMIUM_CACHES {
            browsers.push(source(dir.join(name)));
        }
    }
    firefox(&local.join("Mozilla").join("Firefox").join("Profiles"), &mut browsers);

    let mut apps = Vec::new();
    electron(&roaming, &mut apps);
    electron(&local, &mut apps);

    let wer = local.join("Microsoft").join("Windows").join("WER");
    let shaders = vec![
        source(local.join("D3DSCache")),
        source(local.join("NVIDIA").join("DXCache")),
        source(local.join("NVIDIA").join("GLCache")),
        source(local.join("AMD").join("DxCache")),
        source(local.join("AMD").join("DxcCache")),
        source(local.join("Intel").join("ShaderCache")),
    ];

    let mut temp = Vec::new();
    for dir in [env_path("TEMP"), Some(local.join("Temp"))].into_iter().flatten() {
        if !temp.iter().any(|s: &Source| same(&s.dir, &dir)) {
            temp.push(Source {
                dir,
                min_age: util::DAY,
                keep: &[],
            });
        }
    }

    vec![
        Plan {
            id: "temp",
            name: tr!("Temporary files", "Tệp tạm"),
            detail: tr!("Files apps left in the temp folder more than a day ago", "Tệp ứng dụng để lại trong thư mục tạm quá một ngày"),
            kind: Kind::Files,
            default_on: true,
            sources: temp,
        },
        Plan {
            id: "browsers",
            name: tr!("Browser caches", "Bộ nhớ đệm trình duyệt"),
            detail: tr!("Chrome, Edge, Brave, Firefox, Opera, Vivaldi. Sign-ins and history stay", "Chrome, Edge, Brave, Firefox, Opera, Vivaldi. Giữ nguyên đăng nhập và lịch sử"),
            kind: Kind::Files,
            default_on: true,
            sources: browsers,
        },
        Plan {
            id: "apps",
            name: tr!("App caches", "Bộ nhớ đệm ứng dụng"),
            detail: tr!("Discord, Slack, Teams, VS Code and other Electron apps", "Discord, Slack, Teams, VS Code và các ứng dụng Electron khác"),
            kind: Kind::Files,
            default_on: true,
            sources: apps,
        },
        Plan {
            id: "dev",
            name: tr!("Developer caches", "Bộ nhớ đệm lập trình"),
            detail: tr!("npm, Yarn, pip, uv, Cargo, Gradle, Go, NuGet, Bun. Downloaded again when needed", "npm, Yarn, pip, uv, Cargo, Gradle, Go, NuGet, Bun. Tải lại khi cần"),
            kind: Kind::Files,
            default_on: true,
            sources: dev,
        },
        Plan {
            id: "shaders",
            name: tr!("Graphics shader caches", "Bộ nhớ đệm shader đồ họa"),
            detail: tr!("DirectX, NVIDIA, AMD and Intel. Rebuilt by games and apps", "DirectX, NVIDIA, AMD và Intel. Game và ứng dụng sẽ tạo lại"),
            kind: Kind::Files,
            default_on: true,
            sources: shaders,
        },
        Plan {
            id: "crash",
            name: tr!("Crash dumps and error reports", "Bản ghi lỗi và báo cáo sự cố"),
            detail: tr!("Windows Error Reporting and app crash dumps", "Windows Error Reporting và crash dump của ứng dụng"),
            kind: Kind::Files,
            default_on: true,
            sources: vec![
                source(local.join("CrashDumps")),
                source(wer.join("ReportArchive")),
                source(wer.join("ReportQueue")),
                source(wer.join("Temp")),
            ],
        },
        Plan {
            id: "trash",
            name: tr!("Recycle Bin", "Thùng rác"),
            detail: tr!("Permanently deletes everything in the Recycle Bin", "Xóa vĩnh viễn mọi thứ trong Thùng rác"),
            kind: Kind::Trash,
            default_on: false,
            sources: Vec::new(),
        },
    ]
}

#[cfg(not(windows))]
fn plans() -> Vec<Plan> {
    let home = crate::sys::home();
    let library = home.join("Library");
    let caches = library.join("Caches");
    let support = library.join("Application Support");

    let mut dev = Vec::new();
    for dir in [
        home.join(".npm").join("_cacache"),
        caches.join("Yarn"),
        caches.join("pip"),
        caches.join("pypoetry"),
        caches.join("uv"),
        caches.join("go-build"),
        caches.join("Homebrew"),
        caches.join("CocoaPods"),
        caches.join("org.swift.swiftpm"),
        home.join(".cargo").join("registry").join("cache"),
        home.join(".gradle").join("caches"),
        home.join(".bun").join("install").join("cache"),
        library.join("Developer").join("Xcode").join("DerivedData"),
        library.join("Developer").join("CoreSimulator").join("Caches"),
    ] {
        dev.push(source(dir));
    }

    let mut browsers = vec![
        source(caches.join("Google").join("Chrome")),
        source(caches.join("BraveSoftware")),
        source(caches.join("Microsoft Edge")),
        source(caches.join("Vivaldi")),
        source(caches.join("com.operasoftware.Opera")),
    ];
    for base in [
        support.join("Google").join("Chrome"),
        support.join("BraveSoftware").join("Brave-Browser"),
        support.join("Microsoft Edge"),
        support.join("Vivaldi"),
    ] {
        chromium(&base, &mut browsers);
    }
    firefox(&caches.join("Firefox").join("Profiles"), &mut browsers);

    let mut apps = Vec::new();
    electron(&support, &mut apps);

    let temp = env_path("TMPDIR")
        .map(|dir| {
            vec![Source {
                dir,
                min_age: 3 * util::DAY,
                keep: &[],
            }]
        })
        .unwrap_or_default();

    vec![
        Plan {
            id: "dev",
            name: tr!("Developer caches", "Bộ nhớ đệm lập trình"),
            detail: tr!("Xcode DerivedData, npm, Yarn, pip, Homebrew, Cargo, Gradle, Go, CocoaPods", "Xcode DerivedData, npm, Yarn, pip, Homebrew, Cargo, Gradle, Go, CocoaPods"),
            kind: Kind::Files,
            default_on: true,
            sources: dev,
        },
        Plan {
            id: "browsers",
            name: tr!("Browser caches", "Bộ nhớ đệm trình duyệt"),
            detail: tr!("Chrome, Edge, Brave, Firefox, Opera, Vivaldi. Sign-ins and history stay", "Chrome, Edge, Brave, Firefox, Opera, Vivaldi. Giữ nguyên đăng nhập và lịch sử"),
            kind: Kind::Files,
            default_on: true,
            sources: browsers,
        },
        Plan {
            id: "apps",
            name: tr!("App caches", "Bộ nhớ đệm ứng dụng"),
            detail: tr!("Discord, Slack, Teams, VS Code and other Electron apps", "Discord, Slack, Teams, VS Code và các ứng dụng Electron khác"),
            kind: Kind::Files,
            default_on: true,
            sources: apps,
        },
        Plan {
            id: "logs",
            name: tr!("Logs and crash reports", "Nhật ký và báo cáo sự cố"),
            detail: tr!("Files in ~/Library/Logs", "Tệp trong ~/Library/Logs"),
            kind: Kind::Files,
            default_on: true,
            sources: vec![source(library.join("Logs"))],
        },
        Plan {
            id: "temp",
            name: tr!("Temporary files", "Tệp tạm"),
            detail: tr!("Your temporary folder, entries older than three days", "Thư mục tạm của bạn, mục cũ hơn ba ngày"),
            kind: Kind::Files,
            default_on: true,
            sources: temp,
        },
        Plan {
            id: "caches",
            name: tr!("Other app caches", "Bộ nhớ đệm ứng dụng khác"),
            detail: tr!("Everything else in ~/Library/Caches except Apple's", "Phần còn lại trong ~/Library/Caches, trừ của Apple"),
            kind: Kind::Files,
            default_on: true,
            sources: vec![Source {
                dir: caches,
                min_age: 0,
                keep: &["com.apple.", "CloudKit", "FamilyCircle", "GeoServices", "PassKit"],
            }],
        },
        Plan {
            id: "trash",
            name: tr!("Trash", "Thùng rác"),
            detail: tr!("Permanently deletes everything in the Trash", "Xóa vĩnh viễn mọi thứ trong Thùng rác"),
            kind: Kind::Trash,
            default_on: false,
            sources: Vec::new(),
        },
    ]
}

fn key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

fn same(a: &Path, b: &Path) -> bool {
    key(a) == key(b)
}

fn within(path: &str, root: &str) -> bool {
    path == root || (path.starts_with(root) && path.as_bytes().get(root.len()) == Some(&b'/'))
}

fn overlaps(path: &str, claimed: &[String]) -> bool {
    claimed
        .iter()
        .any(|root| within(path, root) || within(root, path))
}

/// Find every category and measure it. Runs in about a second on a typical machine.
pub fn scan(cancel: &AtomicBool) -> Vec<Category> {
    let now = util::now();
    let mut claimed: Vec<String> = Vec::new();
    let mut categories = Vec::new();
    for plan in plans() {
        let mut items = Vec::new();
        let mut roots = Vec::new();
        for src in &plan.sources {
            let root = key(&src.dir);
            // A folder inside one an earlier category owns is skipped entirely;
            // a folder containing one is listed child by child below.
            if claimed.iter().any(|c| within(&root, c)) {
                continue;
            }
            let Ok(entries) = fs::read_dir(&src.dir) else { continue };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if src.keep.iter().any(|k| name.starts_with(k)) {
                    continue;
                }
                let path = entry.path();
                if overlaps(&key(&path), &claimed) {
                    continue;
                }
                if src.min_age > 0 {
                    let changed = entry.metadata().map(|m| walk::modified(&m)).unwrap_or(now);
                    if now.saturating_sub(changed) < src.min_age {
                        continue;
                    }
                }
                items.push(path);
            }
            roots.push(root);
        }
        claimed.extend(roots);
        categories.push(Category {
            id: plan.id,
            name: plan.name,
            detail: plan.detail,
            kind: plan.kind,
            default_on: plan.default_on,
            items,
            bytes: 0,
            files: 0,
        });
    }

    // Measure every item of every category on one pool.
    let all: Vec<PathBuf> = categories.iter().flat_map(|c| c.items.iter().cloned()).collect();
    let totals = walk::sizes(&all, cancel);
    let mut next = 0;
    for category in &mut categories {
        let count = category.items.len();
        for t in &totals[next..next + count] {
            category.bytes += t.bytes;
            category.files += t.files;
        }
        // Items that vanished or could not be read add nothing; keep the rest.
        next += count;
        if category.kind == Kind::Trash {
            if let Some((bytes, files)) = crate::sys::trash_size() {
                category.bytes = bytes;
                category.files = files;
            }
        }
    }
    categories.retain(|c| c.bytes > 0 || c.files > 0);
    categories
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlap_is_component_aware() {
        let claimed = vec!["/a/b".to_string()];
        assert!(overlaps("/a/b", &claimed));
        assert!(overlaps("/a/b/c", &claimed));
        assert!(overlaps("/a", &claimed));
        assert!(!overlaps("/a/bc", &claimed));
    }

    #[test]
    fn scan_finds_only_safe_items() {
        for category in scan(&AtomicBool::new(false)) {
            for item in &category.items {
                assert!(crate::safety::check(item).is_ok(), "{}", item.display());
            }
        }
    }
}
