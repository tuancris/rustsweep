//! Build output and dependency folders in your code projects.
//!
//! A folder counts only when the project file that produces it sits next to
//! it: `node_modules` beside `package.json`, `target` beside `Cargo.toml`, and
//! so on. Everything found here can be rebuilt with the project's own tools.

use std::{
    collections::HashSet,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
};

use crate::walk;

#[derive(Clone, Debug)]
pub struct Artifact {
    pub path: PathBuf,
    pub kind: &'static str,
    pub bytes: u64,
    pub files: u64,
    /// Newest file inside, in Unix seconds: roughly the last build.
    pub newest: u64,
}

impl Artifact {
    pub fn project(&self) -> &Path {
        self.path.parent().unwrap_or(&self.path)
    }
}

struct Rule {
    dir: &'static str,
    /// A sibling file that proves the folder is build output. A leading `*`
    /// matches by extension.
    marker: &'static [&'static str],
    /// A file that must exist inside the folder instead of a sibling.
    inside: Option<&'static str>,
    kind: &'static str,
}

const RULES: &[Rule] = &[
    Rule { dir: "node_modules", marker: &["package.json"], inside: None, kind: "Node.js" },
    Rule { dir: "target", marker: &["Cargo.toml"], inside: None, kind: "Rust" },
    Rule { dir: ".venv", marker: &[], inside: Some("pyvenv.cfg"), kind: "Python venv" },
    Rule { dir: "venv", marker: &[], inside: Some("pyvenv.cfg"), kind: "Python venv" },
    Rule { dir: ".tox", marker: &["tox.ini", "pyproject.toml", "setup.py"], inside: None, kind: "Python tox" },
    Rule { dir: ".next", marker: &["package.json"], inside: None, kind: "Next.js" },
    Rule { dir: ".nuxt", marker: &["package.json"], inside: None, kind: "Nuxt" },
    Rule { dir: ".svelte-kit", marker: &["package.json"], inside: None, kind: "SvelteKit" },
    Rule { dir: ".turbo", marker: &["package.json"], inside: None, kind: "Turborepo" },
    Rule { dir: ".parcel-cache", marker: &["package.json"], inside: None, kind: "Parcel" },
    Rule { dir: ".angular", marker: &["angular.json"], inside: None, kind: "Angular" },
    Rule { dir: "build", marker: &["build.gradle", "build.gradle.kts"], inside: None, kind: "Gradle" },
    Rule { dir: ".gradle", marker: &["settings.gradle", "settings.gradle.kts", "build.gradle", "build.gradle.kts"], inside: None, kind: "Gradle" },
    Rule { dir: ".dart_tool", marker: &["pubspec.yaml"], inside: None, kind: "Dart" },
    Rule { dir: "build", marker: &["pubspec.yaml"], inside: None, kind: "Flutter" },
    Rule { dir: "obj", marker: &["*.csproj", "*.fsproj", "*.vbproj"], inside: None, kind: ".NET" },
    Rule { dir: "bin", marker: &["*.csproj", "*.fsproj", "*.vbproj"], inside: None, kind: ".NET" },
    Rule { dir: "Pods", marker: &["Podfile"], inside: None, kind: "CocoaPods" },
    Rule { dir: ".build", marker: &["Package.swift"], inside: None, kind: "Swift" },
    Rule { dir: "DerivedData", marker: &["*.xcodeproj", "*.xcworkspace"], inside: None, kind: "Xcode" },
    Rule { dir: "zig-cache", marker: &["build.zig"], inside: None, kind: "Zig" },
    Rule { dir: ".zig-cache", marker: &["build.zig"], inside: None, kind: "Zig" },
    Rule { dir: "zig-out", marker: &["build.zig"], inside: None, kind: "Zig" },
    Rule { dir: "_build", marker: &["mix.exs"], inside: None, kind: "Elixir" },
    Rule { dir: "deps", marker: &["mix.exs"], inside: None, kind: "Elixir" },
    Rule { dir: "vendor", marker: &["composer.json"], inside: None, kind: "PHP Composer" },
    Rule { dir: ".stack-work", marker: &["stack.yaml"], inside: None, kind: "Haskell" },
    Rule { dir: "dist-newstyle", marker: &["cabal.project"], inside: None, kind: "Haskell" },
    Rule { dir: "_opam", marker: &["dune-project"], inside: None, kind: "OCaml" },
    Rule { dir: ".terraform", marker: &["main.tf"], inside: None, kind: "Terraform" },
];

/// Folders never worth descending into while looking for projects.
const SKIP: &[&str] = &[
    "AppData", "Library", "Applications", "$RECYCLE.BIN", "System Volume Information", "Windows",
    "Program Files", "Program Files (x86)", "ProgramData", "Pictures", "Music", "Videos", "Movies",
    "node_modules", "site-packages", "OneDrive", "iCloud Drive",
];

const MAX_DEPTH: usize = 14;

fn marker_present(names: &HashSet<OsString>, marker: &str) -> bool {
    if let Some(ext) = marker.strip_prefix('*') {
        names
            .iter()
            .any(|n| n.to_string_lossy().to_ascii_lowercase().ends_with(ext))
    } else {
        names.contains(&OsString::from(marker))
    }
}

/// Default places to look: your home folder.
pub fn default_roots() -> Vec<PathBuf> {
    vec![crate::sys::home()]
}

/// Walk `roots` and return build folders sorted by size, largest first.
/// `progress` counts folders visited.
pub fn scan(roots: &[PathBuf], cancel: &AtomicBool, progress: &AtomicU64) -> Vec<Artifact> {
    let found = Mutex::new(Vec::<(PathBuf, &'static str)>::new());
    let seeds = roots.iter().map(|r| (r.clone(), 0usize)).collect();
    walk::pool(seeds, cancel, |(dir, depth), next| {
        progress.fetch_add(1, Ordering::Relaxed);
        let Ok(entries) = fs::read_dir(&dir) else { return };
        let mut names = HashSet::new();
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let name = entry.file_name();
            if kind.is_dir() {
                subdirs.push(name.clone());
            }
            names.insert(name);
        }
        for name in subdirs {
            let text = name.to_string_lossy();
            let path = dir.join(&name);
            let rule = RULES.iter().find(|rule| {
                rule.dir == text
                    && match rule.inside {
                        Some(file) => path.join(file).is_file(),
                        None => rule.marker.iter().any(|m| marker_present(&names, m)),
                    }
            });
            if let Some(rule) = rule {
                found.lock().unwrap().push((path, rule.kind));
                continue;
            }
            let hidden = text.starts_with('.') || text.starts_with('$');
            if hidden || depth >= MAX_DEPTH || SKIP.iter().any(|s| s.eq_ignore_ascii_case(&text)) {
                continue;
            }
            next.push((path, depth + 1));
        }
    });

    let found = found.into_inner().unwrap();
    let paths: Vec<PathBuf> = found.iter().map(|(p, _)| p.clone()).collect();
    let totals = walk::sizes(&paths, cancel);
    let mut artifacts: Vec<Artifact> = found
        .into_iter()
        .zip(totals)
        .filter(|(_, t)| t.bytes > 0)
        .map(|((path, kind), t)| Artifact {
            path,
            kind,
            bytes: t.bytes,
            files: t.files,
            newest: t.newest,
        })
        .filter(|a| crate::safety::check(&a.path).is_ok())
        .collect();
    artifacts.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    artifacts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_only_proven_build_folders() {
        let root = crate::walk::tests::scratch("projects");
        let web = root.join("web");
        fs::create_dir_all(web.join("node_modules").join("left-pad")).unwrap();
        fs::write(web.join("package.json"), b"{}").unwrap();
        fs::write(web.join("node_modules").join("left-pad").join("index.js"), b"module.exports=1").unwrap();

        let rust = root.join("deep").join("tool");
        fs::create_dir_all(rust.join("target").join("debug")).unwrap();
        fs::write(rust.join("Cargo.toml"), b"[package]").unwrap();
        fs::write(rust.join("target").join("debug").join("tool.exe"), vec![0u8; 2048]).unwrap();

        // A folder named "target" without Cargo.toml is somebody's data.
        let data = root.join("archery");
        fs::create_dir_all(data.join("target")).unwrap();
        fs::write(data.join("target").join("scores.csv"), b"10,9,10").unwrap();

        let venv = root.join("py").join(".venv");
        fs::create_dir_all(&venv).unwrap();
        fs::write(venv.join("pyvenv.cfg"), b"home = /usr").unwrap();

        let found = scan(&[root.clone()], &AtomicBool::new(false), &AtomicU64::new(0));
        let kinds: Vec<&str> = found.iter().map(|a| a.kind).collect();
        assert_eq!(found.len(), 3, "{kinds:?}");
        assert_eq!(found[0].kind, "Rust");
        assert!(kinds.contains(&"Node.js"));
        assert!(kinds.contains(&"Python venv"));
        assert!(!found.iter().any(|a| a.path.starts_with(&data)));
        fs::remove_dir_all(&root).unwrap();
    }
}
