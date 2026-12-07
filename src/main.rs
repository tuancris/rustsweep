//! RustSweep: a native, fast and safe disk cleaner for Windows and macOS.
//!
//! Without arguments it opens the window. With arguments it runs as a
//! command-line tool (see `rustsweep help`).

#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app;
mod apps;
mod cli;
mod disk;
mod i18n;
mod junk;
mod leftovers;
mod projects;
mod quarantine;
mod safety;
mod sys;
mod ui;
mod updates;
mod util;
mod walk;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => ui::run(false),
        Some("--smoke-test") => ui::run(true),
        // Finder may pass a process serial number when it opens RustSweep.app.
        Some(arg) if arg.starts_with("-psn_") => ui::run(false),
        Some(_) => std::process::exit(cli::run(&args)),
    }
}
