//! Portable names for files obtained from Yandex Disk.
#![forbid(unsafe_code)]

use unicode_normalization::UnicodeNormalization;

/// Normalize a single path component for use on macOS, Linux and Windows.
///
/// ```
/// assert_eq!(disk_downloader::normalize_name("CON.txt"), "_CON.txt");
/// assert_eq!(disk_downloader::normalize_name("a:b "), "a_b");
/// ```
pub fn normalize_name(name: &str) -> String {
    let name: String = name
        .nfc()
        .map(|ch| {
            if ch < ' ' || "<>:\"/\\|?*".contains(ch) {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let name = name.trim_end_matches([' ', '.']);
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let numbered = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || numbered.is_some_and(|s| {
        matches!(
            s,
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        )
    });
    shorten_name(
        &if reserved {
            format!("_{name}")
        } else {
            name.into()
        },
        "",
    )
}

/// Add a collision suffix while retaining an extension of up to 32 bytes.
pub fn shorten_name(name: &str, suffix: &str) -> String {
    let (stem, extension) = match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i - 1 <= 32 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let mut end = stem
        .len()
        .min(240usize.saturating_sub(suffix.len() + extension.len()));
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let stem = stem[..end].trim_end_matches([' ', '.']);
    format!(
        "{}{suffix}{extension}",
        if stem.is_empty() { "_" } else { stem }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn portable_and_idempotent(name in any::<String>()) {
            let name = normalize_name(&name);
            prop_assert!(!name.is_empty() && name.len() <= 240);
            prop_assert!(!name.contains(['/', '\\', '\0']));
            prop_assert_eq!(normalize_name(&name), name);
        }
    }
}
