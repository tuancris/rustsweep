//! Installed applications: size, last use and uninstall.
//!
//! The lists come from the operating system (see `sys`): the Uninstall
//! registry keys on Windows, `.app` bundles on macOS.

use std::{path::PathBuf, sync::atomic::AtomicBool};

use crate::walk;

#[derive(Clone, Debug)]
pub enum Uninstall {
    /// A Windows uninstaller command line from the registry.
    Command(String),
    /// A macOS app bundle, moved to the Trash.
    Bundle(PathBuf),
    None,
}

#[derive(Clone, Debug)]
pub struct App {
    pub name: String,
    /// Publisher on Windows, bundle identifier on macOS.
    pub publisher: String,
    pub version: String,
    pub location: Option<PathBuf>,
    pub bytes: u64,
    /// Unix seconds; 0 when unknown.
    pub installed: u64,
    /// Unix seconds; 0 when the system has no record.
    pub last_used: u64,
    pub uninstall: Uninstall,
    /// Identifiers this app is known by: bundle ids, registry key names.
    pub ids: Vec<String>,
}

/// Fill in sizes the system did not report by measuring install folders.
pub fn measure(apps: &mut [App], cancel: &AtomicBool) {
    let missing: Vec<usize> = (0..apps.len())
        .filter(|&i| apps[i].bytes == 0 && apps[i].location.as_ref().is_some_and(|p| p.is_dir()))
        .collect();
    let roots: Vec<PathBuf> = missing
        .iter()
        .map(|&i| apps[i].location.clone().unwrap())
        .collect();
    for (i, totals) in missing.into_iter().zip(walk::sizes(&roots, cancel)) {
        apps[i].bytes = totals.bytes;
    }
}

pub fn list(cancel: &AtomicBool) -> Vec<App> {
    let mut apps = crate::sys::installed_apps();
    measure(&mut apps, cancel);
    apps.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    apps
}
