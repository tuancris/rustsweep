//! Two interface languages: English (default) and Vietnamese.
//!
//! The language follows the operating system. Set `RUSTSWEEP_LANG=en` or
//! `RUSTSWEEP_LANG=vi` to override it.

use std::sync::OnceLock;

static VIETNAMESE: OnceLock<bool> = OnceLock::new();

pub fn vietnamese() -> bool {
    *VIETNAMESE.get_or_init(|| match std::env::var("RUSTSWEEP_LANG") {
        Ok(lang) if lang.starts_with("vi") => true,
        Ok(lang) if lang.starts_with("en") => false,
        _ => crate::sys::prefers_vietnamese(),
    })
}

/// `tr!("English", "Tiếng Việt")` picks the string for the interface language.
macro_rules! tr {
    ($en:expr, $vi:expr) => {
        if $crate::i18n::vietnamese() {
            $vi
        } else {
            $en
        }
    };
}
pub(crate) use tr;
