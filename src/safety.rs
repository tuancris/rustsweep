//! The last check before RustSweep moves or deletes anything.
//!
//! Every removal goes through [`check`]. It refuses relative paths, `..`,
//! shallow paths such as a drive root, operating-system folders, and any path
//! that is, or contains, a protected user folder.

use std::path::{Component, Path, PathBuf};

use crate::i18n::tr;

fn normalize(path: &Path) -> String {
    let mut text = path.to_string_lossy().replace('\\', "/");
    while text.ends_with('/') && text.len() > 1 {
        text.pop();
    }
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

fn depth(path: &Path) -> usize {
    path.components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .count()
}

/// Folders that must never be removed or contain a removed path's ancestor.
fn protected() -> Vec<PathBuf> {
    let home = crate::sys::home();
    let mut list: Vec<PathBuf> = [
        "", "Desktop", "Documents", "Downloads", "Pictures", "Music", "Videos", "Movies",
        "OneDrive", "iCloud Drive", "Dropbox", ".ssh", ".gnupg", ".config",
    ]
    .iter()
    .map(|name| if name.is_empty() { home.clone() } else { home.join(name) })
    .collect();
    #[cfg(windows)]
    {
        for key in ["APPDATA", "LOCALAPPDATA", "ProgramData", "ProgramFiles", "ProgramFiles(x86)", "SystemRoot", "PUBLIC", "TEMP"] {
            if let Some(value) = std::env::var_os(key) {
                list.push(PathBuf::from(value));
            }
        }
        list.push(home.join("AppData"));
        list.push(home.join("AppData").join("LocalLow"));
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(local);
            list.push(local.join("Programs"));
            list.push(local.join("Packages"));
            list.push(local.join("Microsoft"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        for dir in ["Library", "Library/Caches", "Library/Application Support", "Library/Preferences",
                    "Library/Containers", "Library/Group Containers", "Library/Logs", "Library/Mail",
                    "Library/Mobile Documents", "Library/Keychains", ".Trash"] {
            list.push(home.join(dir));
        }
        for dir in ["/Applications", "/Users", "/Library", "/Volumes", "/private", "/private/var",
                    "/private/tmp", "/opt", "/opt/homebrew", "/usr/local"] {
            list.push(PathBuf::from(dir));
        }
        if let Some(tmp) = std::env::var_os("TMPDIR") {
            list.push(PathBuf::from(tmp));
        }
    }
    list
}

/// Trees nothing may be removed from.
fn forbidden_trees() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
        let mut list = vec![root];
        if let Some(data) = std::env::var_os("ProgramData") {
            list.push(PathBuf::from(data).join("Microsoft"));
        }
        list
    }
    #[cfg(target_os = "macos")]
    {
        ["/System", "/usr/bin", "/usr/lib", "/usr/libexec", "/usr/sbin", "/usr/share", "/bin", "/sbin",
         "/private/etc", "/private/var/db", "/Library/Apple", "/cores"]
            .iter()
            .map(PathBuf::from)
            .collect()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        vec![PathBuf::from("/usr"), PathBuf::from("/etc"), PathBuf::from("/bin")]
    }
}

fn is_within(path: &str, tree: &str) -> bool {
    path == tree || (path.starts_with(tree) && path.as_bytes().get(tree.len()) == Some(&b'/'))
}

/// `Ok(())` when RustSweep may move or delete `path`.
pub fn check(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(tr!("Refused a relative path", "Từ chối đường dẫn tương đối").into());
    }
    if path.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return Err(tr!("Refused a path containing ..", "Từ chối đường dẫn chứa ..").into());
    }
    if depth(path) < 2 {
        return Err(tr!("Refused a top-level folder", "Từ chối thư mục cấp cao nhất").into());
    }
    let target = normalize(path);
    for tree in forbidden_trees() {
        if is_within(&target, &normalize(&tree)) {
            return Err(format!("{} {}", tr!("Protected system location:", "Vị trí hệ thống được bảo vệ:"), tree.display()));
        }
    }
    for folder in protected() {
        let folder = normalize(&folder);
        // Refuse the folder itself and every ancestor of it.
        if is_within(&folder, &target) {
            return Err(format!("{} {}", tr!("Protected folder:", "Thư mục được bảo vệ:"), path.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_dangerous_paths() {
        let home = crate::sys::home();
        assert!(check(Path::new("relative/path")).is_err());
        assert!(check(&home).is_err());
        assert!(check(home.parent().unwrap()).is_err());
        assert!(check(&home.join("Documents")).is_err());
        assert!(check(&home.join("project").join("..").join("Documents")).is_err());
        #[cfg(windows)]
        {
            assert!(check(Path::new("C:\\")).is_err());
            assert!(check(Path::new("C:\\Windows\\Temp\\x")).is_err());
            assert!(check(Path::new("c:\\windows\\system32")).is_err());
            assert!(check(Path::new("C:\\Program Files")).is_err());
            assert!(check(&home.join("AppData")).is_err());
            assert!(check(&home.join("AppData").join("Local")).is_err());
        }
        #[cfg(target_os = "macos")]
        {
            assert!(check(Path::new("/")).is_err());
            assert!(check(Path::new("/System/Library/x")).is_err());
            assert!(check(Path::new("/Applications")).is_err());
            assert!(check(&home.join("Library")).is_err());
            assert!(check(&home.join("Library/Caches")).is_err());
        }
    }

    #[test]
    fn allows_ordinary_removals() {
        let home = crate::sys::home();
        assert!(check(&home.join("code").join("app").join("node_modules")).is_ok());
        assert!(check(&home.join("Downloads").join("old.iso")).is_ok());
        #[cfg(windows)]
        assert!(check(&home.join("AppData").join("Local").join("Temp").join("x.tmp")).is_ok());
        #[cfg(target_os = "macos")]
        assert!(check(&home.join("Library/Caches/com.example.app")).is_ok());
    }
}
