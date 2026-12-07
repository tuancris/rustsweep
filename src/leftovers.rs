//! Folders left behind by apps that are no longer installed.
//!
//! This is a heuristic, so it is deliberately cautious:
//!
//! * a folder is reported only when its name matches **no** installed app,
//!   publisher, install folder or bundle identifier;
//! * folders changed in the last [`MIN_IDLE_DAYS`] days are never reported,
//!   because something is still using them;
//! * well-known system and tool folders are excluded by name;
//! * results are never selected by default, and removal goes to the restore
//!   bin, so a wrong guess can be undone.

use std::{
    collections::HashSet,
    fs,
    path::PathBuf,
    sync::atomic::AtomicBool,
};

use crate::{apps::App, i18n::tr, util, walk};

pub const MIN_IDLE_DAYS: u64 = 60;
const MIN_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Confidence {
    Medium,
    High,
}

#[derive(Clone, Debug)]
pub struct Leftover {
    pub path: PathBuf,
    pub bytes: u64,
    pub newest: u64,
    pub confidence: Confidence,
    pub reason: String,
}

/// Words too common to tie a folder to an app.
const STOPWORDS: &[&str] = &[
    "the", "for", "and", "app", "apps", "inc", "llc", "ltd", "gmbh", "corp", "corporation", "company",
    "software", "systems", "technologies", "technology", "studio", "studios", "games", "game",
    "update", "updater", "setup", "installer", "x64", "x86", "64", "32", "bit", "version", "edition",
    "free", "pro", "plus", "lite", "beta", "user", "data", "files", "tools", "tool", "desktop",
    "client", "service", "services", "helper", "runtime", "windows", "microsoft", "com", "org", "net",
    "io", "www", "en", "us", "the", "of", "by", "co", "group", "labs", "team", "cloud",
];

/// Folder names that belong to Windows, macOS or common tools rather than an installed app.
const SYSTEM: &[&str] = &[
    "microsoft", "windows", "packages", "temp", "tmp", "programs", "commonfiles", "windowsapps",
    "windowsdefender", "windowsdefenderadvancedthreatprotection", "windowsnt", "windowsmail",
    "windowsmediaplayer", "windowsphotoviewer", "windowsportabledevices", "windowspowershell",
    "windowssidebar", "windowssecurity", "internetexplorer", "modifiablewindowsapps",
    "referenceassemblies", "msbuild", "dotnet", "packagecache", "nvidia", "nvidiacorporation",
    "intel", "amd", "ati", "realtek", "comms", "connecteddevicesplatform", "crashdumps",
    "d3dscache", "peerdistrepub", "placeholdertilelogofolder", "virtualstore", "history",
    "softwaredistribution", "usoshared", "usoprivate", "ssh", "regid19910600commicrosoft",
    "npm", "npmcache", "pip", "pnpm", "pnpmstore", "yarn", "nvm", "nodejs", "node", "gradle",
    "deno", "bun", "zig", "cargo", "rustup", "go", "gobuild", "nuget", "pypoetry", "uv", "python",
    "squirreltemp", "github", "git", "fontcache", "iconcache", "identities", "media", "vault",
    "credentials", "crypto", "protect", "systemcertificates", "spoolerlogs", "sentry", "logs",
    "cache", "caches", "low", "localstate", "lxss", "wsl", "docker", "dockerdesktop", "containers",
    "applicationdata", "oem", "dell", "hp", "lenovo", "asus", "acer", "msi", "samsung", "huawei",
    "xboxlive", "xbox", "mozilla", "chocolatey", "scoop", "winget", "ollama", "huggingface",
    "addressbook", "callhistorydb", "clouddocs", "knowledge", "fileprovider", "mobilesync",
    "syncservices", "dock", "crashreporter", "diagnosticreports", "cloudkit", "icloud",
    // OEM driver software that installs as services, not as listed apps.
    "rivetnetworks", "killer", "waves", "maxxaudio", "pcdr", "supportassist", "goodix", "synaptics",
    "elan", "conexant", "dolby", "dts", "nahimic", "smartbyte", "whesvc", "propagation", "publishers",
    "windowsholographicdevices", "windowsappcertificationkit", "uninstallinformation",
];

/// Names a folder may be matched against.
#[derive(Default)]
pub struct Known {
    squashed: HashSet<String>,
    words: HashSet<String>,
    ids: Vec<String>,
}

impl Known {
    fn add_name(&mut self, value: &str) {
        let squashed = util::squash(value);
        if squashed.len() >= 3 {
            self.squashed.insert(squashed);
        }
        for word in util::tokens(value) {
            if word.len() >= 4 && !STOPWORDS.contains(&word.as_str()) {
                self.words.insert(word);
            }
        }
    }

    /// `extra`: names of software missing from the app list (Store packages,
    /// shortcuts, running programs).
    pub fn new(apps: &[App], extra: &[String]) -> Known {
        let mut known = Known::default();
        for name in extra {
            known.add_name(name);
        }
        for app in apps {
            known.add_name(&app.name);
            known.add_name(&app.publisher);
            if let Some(location) = &app.location {
                // "C:\Program Files\Vendor\Product" -> "Vendor", "Product".
                for part in location.components().rev().take(2) {
                    known.add_name(&part.as_os_str().to_string_lossy());
                }
            }
            for id in &app.ids {
                let id = id.to_lowercase();
                // Vendor of a reverse-DNS identifier: "com.google.Chrome" -> "google".
                if let Some(vendor) = id.split('.').nth(1) {
                    if id.matches('.').count() >= 2 && vendor.len() >= 3 {
                        known.squashed.insert(util::squash(vendor));
                    }
                }
                known.ids.push(id);
            }
        }
        known
    }

    /// True when `name` (a folder or file name) plausibly belongs to an installed app.
    pub fn matches(&self, name: &str) -> bool {
        let lower = name.to_lowercase();
        let stem = lower
            .strip_suffix(".plist")
            .or_else(|| lower.strip_suffix(".savedstate"))
            .unwrap_or(&lower);
        if stem.matches('.').count() >= 2 {
            // Reverse-DNS: same id, a prefix of one another, or the same vendor.
            if self.ids.iter().any(|id| {
                id == stem
                    || stem.starts_with(&format!("{id}."))
                    || id.starts_with(&format!("{stem}."))
            }) {
                return true;
            }
            if let Some(vendor) = stem.split('.').nth(1) {
                if self.squashed.contains(&util::squash(vendor)) {
                    return true;
                }
            }
        }
        // "org.vendor.product": compare the product part too.
        if let Some(last) = stem.rsplit('.').next().filter(|_| stem.contains('.')) {
            let last = util::squash(last);
            if last.len() >= 4 && self.squashed.contains(&last) {
                return true;
            }
        }
        let squashed = util::squash(stem);
        if squashed.len() < 3 || self.squashed.contains(&squashed) {
            return true;
        }
        // "ZaloData" belongs to "Zalo".
        if self.squashed.iter().any(|k| k.len() >= 4 && squashed.starts_with(k.as_str())) {
            return true;
        }
        if squashed.len() >= 4
            && self
                .squashed
                .iter()
                .any(|k| (k.len() >= 4 && k.contains(&squashed)) || (k.len() >= 5 && squashed.contains(k.as_str())))
        {
            return true;
        }
        util::tokens(stem)
            .iter()
            .any(|w| w.len() >= 4 && self.words.contains(w))
    }
}

fn is_system(name: &str) -> bool {
    let lower = name.to_lowercase();
    if lower.starts_with('.') || lower.starts_with('{') || lower.starts_with("com.apple.") || lower.starts_with("apple") {
        return true;
    }
    let squashed = util::squash(name);
    SYSTEM.iter().any(|s| squashed == *s || (s.len() >= 6 && squashed.starts_with(s)))
}

struct Root {
    dir: PathBuf,
    /// Only consider reverse-DNS names (macOS Library folders).
    ids_only: bool,
}

fn roots() -> Vec<Root> {
    let home = crate::sys::home();
    #[cfg(windows)]
    {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| home.join("AppData").join("Local"));
        let mut dirs = vec![
            std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| home.join("AppData").join("Roaming")),
            local.join("Programs"),
            local.clone(),
            home.join("AppData").join("LocalLow"),
        ];
        for key in ["ProgramData", "ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(dir) = std::env::var_os(key) {
                dirs.push(PathBuf::from(dir));
            }
        }
        dirs.into_iter().map(|dir| Root { dir, ids_only: false }).collect()
    }
    #[cfg(not(windows))]
    {
        // Containers and Group Containers are skipped: reading them makes
        // macOS ask for permission to access other apps' data.
        let library = home.join("Library");
        ["Application Support", "Caches", "Preferences", "Saved Application State", "Logs", "HTTPStorages", "WebKit", "LaunchAgents"]
            .iter()
            .map(|dir| Root { dir: library.join(dir), ids_only: true })
            .collect()
    }
}

fn has_program(dir: &std::path::Path) -> bool {
    let program = |name: &str| {
        let lower = name.to_ascii_lowercase();
        lower.ends_with(".exe") || lower.ends_with(".app")
    };
    fs::read_dir(dir)
        .map(|entries| {
            entries.flatten().take(500).any(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                // Also look one level down: "Vendor\Product\app.exe".
                program(&name)
                    || (e.file_type().is_ok_and(|t| t.is_dir())
                        && fs::read_dir(e.path())
                            .map(|inner| inner.flatten().take(200).any(|i| program(&i.file_name().to_string_lossy())))
                            .unwrap_or(false))
            })
        })
        .unwrap_or(false)
}

pub fn find(apps: &[App], cancel: &AtomicBool) -> Vec<Leftover> {
    let known = Known::new(apps, &crate::sys::other_app_names());
    let mut candidates = Vec::new();
    for root in roots() {
        let Ok(entries) = fs::read_dir(&root.dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() || (!kind.is_dir() && !root.ids_only) {
                continue;
            }
            if root.ids_only && name.matches('.').count() < 2 {
                continue;
            }
            if is_system(&name) || known.matches(&name) {
                continue;
            }
            let path = entry.path();
            // A folder with programs at its top is an app someone can still run.
            if kind.is_dir() && has_program(&path) {
                continue;
            }
            // An installed app's own folder, e.g. %LOCALAPPDATA%\Programs\Foo.
            if apps.iter().any(|a| a.location.as_deref().is_some_and(|l| l.starts_with(&path) || path.starts_with(l))) {
                continue;
            }
            candidates.push(path);
        }
    }
    candidates.sort();
    candidates.dedup();
    let totals = walk::sizes(&candidates, cancel);
    let now = util::now();
    // Undocumented, for testing on freshly installed machines.
    let min_idle = std::env::var("RUSTSWEEP_LEFTOVER_MIN_DAYS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(MIN_IDLE_DAYS);
    let mut leftovers: Vec<Leftover> = candidates
        .into_iter()
        .zip(totals)
        .filter(|(path, t)| {
            let idle = now.saturating_sub(t.newest) / util::DAY;
            t.bytes >= MIN_BYTES && t.newest > 0 && idle >= min_idle && crate::safety::check(path).is_ok()
        })
        .map(|(path, t)| {
            let idle = now.saturating_sub(t.newest) / util::DAY;
            let confidence = if idle >= 365 { Confidence::High } else { Confidence::Medium };
            let reason = format!(
                "{} {}",
                tr!("Matches no installed app; untouched for", "Không khớp ứng dụng nào đang cài; không thay đổi trong"),
                if crate::i18n::vietnamese() { format!("{idle} ngày") } else { format!("{idle} days") }
            );
            Leftover { path, bytes: t.bytes, newest: t.newest, confidence, reason }
        })
        .collect();
    leftovers.sort_by(|a, b| b.confidence.cmp(&a.confidence).then(b.bytes.cmp(&a.bytes)));
    leftovers
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::Uninstall;

    fn app(name: &str, publisher: &str, location: Option<&str>, ids: &[&str]) -> App {
        App {
            name: name.into(),
            publisher: publisher.into(),
            version: String::new(),
            location: location.map(PathBuf::from),
            bytes: 0,
            installed: 0,
            last_used: 0,
            uninstall: Uninstall::None,
            ids: ids.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn matches_installed_apps_generously() {
        let apps = vec![
            app("Microsoft Visual Studio Code", "Microsoft Corporation", Some("C:\\Users\\me\\AppData\\Local\\Programs\\Microsoft VS Code"), &[]),
            app("JetBrains Toolbox", "JetBrains s.r.o.", None, &[]),
            app("Discord", "Discord Inc.", None, &[]),
            app("Google Chrome", "", None, &["com.google.Chrome"]),
            app("Spotify", "", None, &["com.spotify.client"]),
        ];
        let known = Known::new(&apps, &[]);
        assert!(known.matches("JetBrains"));
        assert!(known.matches("discord"));
        assert!(known.matches("Microsoft VS Code"));
        assert!(known.matches("com.google.Keystone.Agent.plist"));
        assert!(known.matches("com.spotify.client.helper"));
        assert!(known.matches("Spotify"));
        assert!(!known.matches("Skype"));
        assert!(!known.matches("com.tinyspeck.slackmacgap"));
        assert!(!known.matches("Zoom"));
    }

    #[test]
    fn excludes_system_folders() {
        assert!(is_system("Microsoft"));
        assert!(is_system("Packages"));
        assert!(is_system("com.apple.Safari"));
        assert!(is_system("{6F7A1B2C}"));
        assert!(is_system("npm-cache"));
        assert!(is_system("MobileSync"));
        assert!(!is_system("Skype"));
    }
}
