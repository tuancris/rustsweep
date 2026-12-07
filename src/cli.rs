//! Command-line interface. Every command that deletes needs `--yes`;
//! without it, commands only report. `--json` prints machine-readable output
//! for scripts and AI agents.

use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU64},
    time::Instant,
};

use serde_json::json;

use crate::{apps, disk, junk, leftovers, projects, quarantine, util, walk};

const HELP: &str = "RustSweep — fast, safe disk cleanup

USAGE
  rustsweep                         open the app
  rustsweep scan [--json]           list junk by category
  rustsweep clean [--yes] [--only ID,ID] [--include-trash] [--json]
                                    remove junk (dry run without --yes)
  rustsweep projects [PATH...] [--older-than DAYS] [--yes] [--json]
                                    find build folders (node_modules, target, .venv, ...)
                                    and delete those not built for DAYS (default 30)
  rustsweep apps [--json]           installed apps with size and last use
  rustsweep leftovers [--json]      folders left behind by uninstalled apps
  rustsweep disk PATH [--top N] [--json]
                                    largest folders and files under PATH
  rustsweep bin [list|restore ID|empty --yes] [--json]
                                    the restore bin
  rustsweep version

Nothing is deleted without --yes. Leftovers and disk items are never deleted
from the command line; move them to the restore bin from the app.";

struct Args {
    words: Vec<String>,
    json: bool,
    yes: bool,
    trash: bool,
    only: Vec<String>,
    older_than: u64,
    top: usize,
}

fn parse(raw: &[String]) -> Result<Args, String> {
    let mut args = Args {
        words: Vec::new(),
        json: false,
        yes: false,
        trash: false,
        only: Vec::new(),
        older_than: 30,
        top: 20,
    };
    let mut iter = raw.iter().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--json" => args.json = true,
            "--yes" | "-y" => args.yes = true,
            "--include-trash" => args.trash = true,
            "--only" => {
                let value = iter.next().ok_or("--only needs a value")?;
                args.only = value.split(',').map(|s| s.trim().to_string()).collect();
            }
            "--older-than" => {
                args.older_than = iter.next().and_then(|v| v.parse().ok()).ok_or("--older-than needs a number of days")?;
            }
            "--top" => {
                args.top = iter.next().and_then(|v| v.parse().ok()).ok_or("--top needs a number")?;
            }
            other if other.starts_with('-') => return Err(format!("unknown option {other}")),
            other => args.words.push(other.to_string()),
        }
    }
    Ok(args)
}

#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE};
    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        if handle.is_null() {
            AttachConsole(ATTACH_PARENT_PROCESS);
            println!();
        }
    }
}

#[cfg(not(windows))]
fn attach_console() {}

pub fn run(raw: &[String]) -> i32 {
    attach_console();
    let args = match parse(raw) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("error: {error}\n\n{HELP}");
            return 2;
        }
    };
    let cancel = AtomicBool::new(false);
    match raw[0].as_str() {
        "help" | "--help" | "-h" => println!("{HELP}"),
        "version" | "--version" | "-V" => println!("rustsweep {}", env!("CARGO_PKG_VERSION")),
        "scan" | "clean" => return clean(&args, raw[0] == "clean", &cancel),
        "projects" => return projects(&args, &cancel),
        "apps" => {
            let list = apps::list(&cancel);
            if args.json {
                let rows: Vec<_> = list
                    .iter()
                    .map(|a| json!({"name": a.name, "publisher": a.publisher, "version": a.version, "bytes": a.bytes,
                        "location": a.location, "installed": a.installed, "last_used": a.last_used}))
                    .collect();
                print_json(json!(rows));
            } else {
                for a in &list {
                    println!("{:>10}  {:<14}  {}", util::bytes(a.bytes), util::age(a.last_used), a.name);
                }
                println!("\n{} apps, {}", list.len(), util::bytes(list.iter().map(|a| a.bytes).sum()));
            }
        }
        "leftovers" => {
            let found = leftovers::find(&crate::sys::installed_apps(), &cancel);
            if args.json {
                let rows: Vec<_> = found
                    .iter()
                    .map(|l| json!({"path": l.path, "bytes": l.bytes, "last_changed": l.newest,
                        "confidence": format!("{:?}", l.confidence).to_lowercase(), "reason": l.reason}))
                    .collect();
                print_json(json!(rows));
            } else {
                for l in &found {
                    println!("{:>10}  {:<6}  {}", util::bytes(l.bytes), format!("{:?}", l.confidence), l.path.display());
                }
                println!("\n{} folders. Review them in the app; removal there can be undone.", found.len());
            }
        }
        "disk" => {
            let Some(root) = args.words.first().map(PathBuf::from) else {
                eprintln!("usage: rustsweep disk PATH");
                return 2;
            };
            let tree = disk::scan(&root, &cancel, &AtomicU64::new(0));
            let top: Vec<_> = tree.nodes[0]
                .children
                .iter()
                .take(args.top)
                .map(|&id| (tree.path(id), tree.nodes[id as usize].bytes))
                .collect();
            if args.json {
                print_json(json!({
                    "root": tree.root, "bytes": tree.nodes[0].bytes, "files": tree.total_files(),
                    "folders": tree.nodes.len(), "milliseconds": tree.elapsed.as_millis() as u64,
                    "largest_folders": top.iter().map(|(p, b)| json!({"path": p, "bytes": b})).collect::<Vec<_>>(),
                    "largest_files": tree.top_files.iter().take(args.top).map(|(b, p)| json!({"path": p, "bytes": b})).collect::<Vec<_>>(),
                }));
            } else {
                println!(
                    "{}: {} in {} files and {} folders, scanned in {}\n",
                    root.display(),
                    util::bytes(tree.nodes[0].bytes),
                    util::count(tree.total_files()),
                    util::count(tree.nodes.len() as u64),
                    util::seconds(tree.elapsed)
                );
                println!("Largest folders");
                for (path, bytes) in &top {
                    println!("{:>10}  {}", util::bytes(*bytes), path.display());
                }
                println!("\nLargest files");
                for (bytes, path) in tree.top_files.iter().take(args.top) {
                    println!("{:>10}  {}", util::bytes(*bytes), path.display());
                }
            }
        }
        "bin" => return bin(&args),
        other => {
            eprintln!("unknown command {other}\n\n{HELP}");
            return 2;
        }
    }
    0
}

fn print_json(value: serde_json::Value) {
    println!("{}", serde_json::to_string_pretty(&value).unwrap_or_default());
}

fn clean(args: &Args, clean: bool, cancel: &AtomicBool) -> i32 {
    let started = Instant::now();
    let categories = junk::scan(cancel);
    let elapsed = started.elapsed();
    let chosen = |c: &junk::Category| {
        if !args.only.is_empty() {
            args.only.iter().any(|id| id == c.id)
        } else if c.kind == junk::Kind::Trash {
            args.trash
        } else {
            c.default_on
        }
    };
    let total: u64 = categories.iter().filter(|c| chosen(c)).map(|c| c.bytes).sum();
    if !clean || !args.yes {
        if args.json {
            let rows: Vec<_> = categories
                .iter()
                .map(|c| json!({"id": c.id, "name": c.name, "bytes": c.bytes, "files": c.files, "selected": chosen(c)}))
                .collect();
            print_json(json!({"categories": rows, "selected_bytes": total, "milliseconds": elapsed.as_millis() as u64}));
        } else {
            for c in &categories {
                println!("{} {:>10}  {:<9} {}", if chosen(c) { "[x]" } else { "[ ]" }, util::bytes(c.bytes), c.id, c.name);
            }
            println!("\n{} selected, scanned in {}.", util::bytes(total), util::seconds(elapsed));
            if clean {
                println!("Dry run. Add --yes to clean.");
            } else {
                println!("Run `rustsweep clean --yes` to clean the selected categories.");
            }
        }
        return 0;
    }
    let mut removed = walk::Removed::default();
    for category in categories.iter().filter(|c| chosen(c)) {
        if category.kind == junk::Kind::Trash {
            match crate::sys::empty_trash() {
                Ok(()) => removed.bytes += category.bytes,
                Err(_) => removed.failed += 1,
            }
            continue;
        }
        for item in &category.items {
            match quarantine::stage(item) {
                Ok(Some(path)) => removed.add(quarantine::delete_all(&[path])),
                Ok(None) => {}
                Err(_) => removed.failed += 1,
            }
        }
    }
    report(args, removed, started);
    0
}

fn report(args: &Args, removed: walk::Removed, started: Instant) {
    if args.json {
        print_json(json!({"freed_bytes": removed.bytes, "files": removed.files, "skipped": removed.failed,
            "milliseconds": started.elapsed().as_millis() as u64}));
    } else {
        println!(
            "Freed {} ({} files) in {}. {} items in use were skipped.",
            util::bytes(removed.bytes),
            util::count(removed.files),
            util::seconds(started.elapsed()),
            removed.failed
        );
    }
}

fn projects(args: &Args, cancel: &AtomicBool) -> i32 {
    let started = Instant::now();
    let roots: Vec<PathBuf> = if args.words.is_empty() {
        projects::default_roots()
    } else {
        args.words.iter().map(PathBuf::from).collect()
    };
    let found = projects::scan(&roots, cancel, &AtomicU64::new(0));
    let cutoff = util::now().saturating_sub(args.older_than * util::DAY);
    let stale: Vec<&projects::Artifact> = found.iter().filter(|a| a.newest < cutoff).collect();
    if !args.yes {
        if args.json {
            let rows: Vec<_> = found
                .iter()
                .map(|a| json!({"path": a.path, "kind": a.kind, "bytes": a.bytes, "last_built": a.newest, "stale": a.newest < cutoff}))
                .collect();
            print_json(json!({"artifacts": rows, "milliseconds": started.elapsed().as_millis() as u64}));
        } else {
            for a in &found {
                let mark = if a.newest < cutoff { "[x]" } else { "[ ]" };
                println!("{mark} {:>10}  {:<12} {:<14} {}", util::bytes(a.bytes), a.kind, util::age(a.newest), a.path.display());
            }
            println!(
                "\n{} build folders, {} total. {} not built in {} days ({}). Add --yes to delete those.",
                found.len(),
                util::bytes(found.iter().map(|a| a.bytes).sum()),
                stale.len(),
                args.older_than,
                util::bytes(stale.iter().map(|a| a.bytes).sum())
            );
        }
        return 0;
    }
    let mut removed = walk::Removed::default();
    for artifact in stale {
        if let Ok(Some(path)) = quarantine::stage(&artifact.path) {
            removed.add(quarantine::delete_all(&[path]));
        }
    }
    report(args, removed, started);
    0
}

fn bin(args: &Args) -> i32 {
    let mut bin = quarantine::Bin::load();
    match args.words.first().map(String::as_str).unwrap_or("list") {
        "list" => {
            if args.json {
                print_json(serde_json::to_value(&bin.entries).unwrap_or_default());
            } else {
                for e in &bin.entries {
                    println!("{:>20}  {:>10}  {}", e.id, util::bytes(e.bytes), e.original.display());
                }
                println!("\n{} items, {}", bin.entries.len(), util::bytes(bin.bytes()));
            }
        }
        "restore" => {
            let Some(id) = args.words.get(1).and_then(|v| v.parse().ok()) else {
                eprintln!("usage: rustsweep bin restore ID");
                return 2;
            };
            if let Err(error) = bin.restore(id) {
                eprintln!("{error}");
                return 1;
            }
            println!("Restored.");
        }
        "empty" => {
            if !args.yes {
                println!("{} would be deleted permanently. Add --yes.", util::bytes(bin.bytes()));
                return 0;
            }
            let ids: Vec<u64> = bin.entries.iter().map(|e| e.id).collect();
            let removed = quarantine::delete_all(&bin.take(&ids));
            println!("Deleted {}.", util::bytes(removed.bytes));
        }
        other => {
            eprintln!("unknown bin command {other}");
            return 2;
        }
    }
    0
}
