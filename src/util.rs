use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::i18n::tr;

/// Explorer counts in powers of 1024 and Finder in powers of 1000; follow the host.
const UNIT: f64 = if cfg!(target_os = "macos") { 1000.0 } else { 1024.0 };

pub fn bytes(value: u64) -> String {
    const NAMES: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut size = value as f64;
    let mut unit = 0;
    while size >= UNIT && unit + 1 < NAMES.len() {
        size /= UNIT;
        unit += 1;
    }
    if unit == 0 {
        format!("{value} B")
    } else if size >= 100.0 {
        format!("{size:.0} {}", NAMES[unit])
    } else {
        format!("{size:.1} {}", NAMES[unit])
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn unix(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

pub const DAY: u64 = 24 * 60 * 60;

/// "today", "3 days ago", "5 months ago", "2 years ago".
pub fn age(timestamp: u64) -> String {
    if timestamp == 0 {
        return "—".into();
    }
    let days = now().saturating_sub(timestamp) / DAY;
    match days {
        0 => tr!("today", "hôm nay").into(),
        1 => tr!("yesterday", "hôm qua").into(),
        2..=44 => format!("{days} {}", tr!("days ago", "ngày trước")),
        45..=729 => format!("{} {}", days / 30, tr!("months ago", "tháng trước")),
        _ => format!("{} {}", days / 365, tr!("years ago", "năm trước")),
    }
}

/// "in 6 days", "in 3 hours".
pub fn remaining(seconds: u64) -> String {
    if seconds >= DAY {
        format!("{} {}", tr!("in", "còn"), plural(seconds / DAY, "day"))
    } else {
        let hours = (seconds / 3600).max(1);
        format!("{} {}", tr!("in", "còn"), plural(hours, "hour"))
    }
}

fn plural(count: u64, unit: &str) -> String {
    if crate::i18n::vietnamese() {
        let word = if unit == "day" { "ngày" } else { "giờ" };
        format!("{count} {word}")
    } else if count == 1 {
        format!("1 {unit}")
    } else {
        format!("{count} {unit}s")
    }
}

pub fn count(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(if crate::i18n::vietnamese() { '.' } else { ',' });
        }
        out.push(ch);
    }
    out
}

pub fn seconds(duration: Duration) -> String {
    let ms = duration.as_millis();
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", duration.as_secs_f64())
    }
}

/// Lowercase alphanumeric words, used to match folder names against app names.
pub fn tokens(value: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut previous_lower = false;
    for ch in value.chars() {
        if ch.is_alphanumeric() {
            // Split "JetBrainsToolbox" into "jetbrains" and "toolbox".
            if ch.is_uppercase() && previous_lower && !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            previous_lower = ch.is_lowercase();
            word.extend(ch.to_lowercase());
        } else {
            previous_lower = false;
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// The name squashed to lowercase letters and digits: "Visual Studio Code" -> "visualstudiocode".
pub fn squash(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sizes() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(999), "999 B");
        assert!(bytes(5 * 1024 * 1024 * 1024).starts_with('5'));
    }

    #[test]
    fn splits_words() {
        assert_eq!(tokens("JetBrains Toolbox"), ["jet", "brains", "toolbox"]);
        assert_eq!(tokens("Mozilla Firefox (x64 en-US)"), ["mozilla", "firefox", "x64", "en", "us"]);
        assert_eq!(squash("Visual Studio Code"), "visualstudiocode");
    }

    #[test]
    fn groups_digits() {
        if !crate::i18n::vietnamese() {
            assert_eq!(count(1234567), "1,234,567");
        }
    }
}
