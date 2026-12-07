//! Update notifications from GitHub Releases.
//!
//! RustSweep asks the GitHub API for the latest published release at launch
//! and every few hours. On Windows the update is downloaded, checked against
//! the SHA-256 digest GitHub publishes for the file, and installed in place.
//! On macOS the new disk image is opened in the browser.

use serde::Deserialize;

pub const REPOSITORY: &str = "tuancris/rustsweep";
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
pub const CHECK_EVERY_SECS: u64 = 6 * 60 * 60;
const MAX_RESPONSE: usize = 512 * 1024;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub version: String,
    pub page: String,
    pub download: Option<String>,
    pub size: u64,
    pub sha256: Option<String>,
}

pub fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let text = text.trim().trim_start_matches('v');
    let core = text.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    Some((parts.next()??, parts.next().unwrap_or(Some(0))?, parts.next().unwrap_or(Some(0))?))
}

pub fn newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// File name of the release asset this build should update to.
pub fn asset_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "rustsweep-macos-universal.dmg"
    } else if crate::sys::is_installed() {
        "rustsweep-windows-x64-setup.exe"
    } else {
        "rustsweep-windows-x64.exe"
    }
}

fn select(release: Release, current: &str) -> Option<Update> {
    if release.draft || release.prerelease || !newer(&release.tag_name, current) {
        return None;
    }
    let version = release.tag_name.trim_start_matches('v').to_string();
    let asset = release.assets.iter().find(|a| a.name == asset_name());
    Some(Update {
        version,
        page: release.html_url,
        download: asset.map(|a| a.browser_download_url.clone()),
        size: asset.map(|a| a.size).unwrap_or(0),
        sha256: asset
            .and_then(|a| a.digest.as_deref())
            .and_then(|d| d.strip_prefix("sha256:"))
            .filter(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_ascii_lowercase),
    })
}

/// `Ok(None)` when this is the latest version.
pub fn check() -> Result<Option<Update>, String> {
    let url = format!("https://api.github.com/repos/{REPOSITORY}/releases/latest");
    let body = crate::sys::http_get(&url, MAX_RESPONSE)?;
    let release: Release = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    Ok(select(release, CURRENT))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(newer("v0.2.0", "0.1.9"));
        assert!(newer("1.0.0", "0.99.99"));
        assert!(!newer("v0.1.0", "0.1.0"));
        assert!(!newer("garbage", "0.1.0"));
        assert_eq!(parse_version("v1.2.3-beta.1"), Some((1, 2, 3)));
    }

    #[test]
    fn picks_the_matching_asset() {
        let json = format!(
            r#"{{"tag_name":"v9.0.0","html_url":"https://example.com/r","draft":false,"prerelease":false,
               "assets":[{{"name":"{}","browser_download_url":"https://example.com/a","size":42,
               "digest":"sha256:{}"}}]}}"#,
            asset_name(),
            "AB".repeat(32)
        );
        let release: Release = serde_json::from_str(&json).unwrap();
        let update = select(release, "0.1.0").unwrap();
        assert_eq!(update.version, "9.0.0");
        assert_eq!(update.download.as_deref(), Some("https://example.com/a"));
        assert_eq!(update.sha256.unwrap(), "ab".repeat(32));
        let old: Release = serde_json::from_str(r#"{"tag_name":"v0.0.1","html_url":"x"}"#).unwrap();
        assert!(select(old, "0.1.0").is_none());
    }
}
