//! Settings shared by the terminal menu and unattended runs.
use crate::app::Settings;
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, FixedOffset, NaiveDate, TimeZone};
use dialoguer::{Input, Password, Select};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const KEYS: [&str; 6] = [
    "CLIENT_ID",
    "CLIENT_SECRET",
    "MAX_RETRIES",
    "DOWNLOAD_DIR",
    "MODIFIED_SINCE",
    "VERIFY_TLS",
];

fn file_settings() -> Result<BTreeMap<String, String>> {
    match fs::read_to_string(".env") {
        Ok(source) => parse_settings(&source),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(error).context("Не удалось прочитать .env"),
    }
}

fn parse_settings(source: &str) -> Result<BTreeMap<String, String>> {
    use regex::Regex;
    use std::sync::LazyLock;
    static VALUE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^(?:'(?P<single>(?:\\'|[^'])*)'|"(?P<double>(?:\\"|[^"])*)")[ \t]*(?:#.*)?$"#)
            .expect("dotenv quote regex")
    });
    static COMMENT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\s+#").expect("dotenv comment regex"));
    let mut settings = BTreeMap::new();
    for line in source.trim_start_matches('\u{feff}').lines() {
        let line = line.trim_start();
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        let Some((key, raw)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim_end().trim_matches('\'');
        if !KEYS.contains(&key) {
            continue;
        }
        let raw = raw.trim();
        let value = if raw.starts_with(['\'', '"']) {
            let quotes = VALUE
                .captures(raw)
                .with_context(|| format!("Некорректное значение {key} в .env"))?;
            if let Some(single) = quotes.name("single") {
                unescape(single.as_str(), false)
            } else {
                unescape(&quotes["double"], true)
            }
        } else {
            COMMENT.split(raw).next().unwrap_or("").trim_end().into()
        };
        settings.insert(key.to_owned(), value);
    }
    Ok(settings)
}

fn unescape(raw: &str, double: bool) -> String {
    let mut chars = raw.chars().peekable();
    let mut value = String::new();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            value.push(ch);
            continue;
        }
        let escaped = match chars.peek() {
            Some(ch @ ('\\' | '\'')) => Some(*ch),
            Some('"') if double => Some('"'),
            Some('n') if double => Some('\n'),
            Some('r') if double => Some('\r'),
            Some('t') if double => Some('\t'),
            Some('a') if double => Some('\x07'),
            Some('b') if double => Some('\x08'),
            Some('f') if double => Some('\x0c'),
            Some('v') if double => Some('\x0b'),
            _ => None,
        };
        if let Some(escaped) = escaped {
            chars.next();
            value.push(escaped);
        } else {
            value.push(ch);
        }
    }
    value
}

fn lookup(file: &BTreeMap<String, String>, key: &str) -> String {
    env::var(key)
        .ok()
        .or_else(|| file.get(key).cloned())
        .unwrap_or_default()
}

fn date(value: &str) -> Result<Option<DateTime<FixedOffset>>> {
    if value.is_empty() {
        return Ok(None);
    }
    let parsed = NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .ok()
        .filter(|d| d.format("%Y-%m-%d").to_string() == value)
        .context("Дата начала выгрузки должна быть существующей датой в формате yyyy-mm-dd")?;
    let offset = FixedOffset::east_opt(3 * 3600).expect("fixed offset");
    Ok(offset
        .from_local_datetime(&parsed.and_hms_opt(0, 0, 1).expect("valid time"))
        .single())
}

pub fn settings() -> Result<Settings> {
    let file = file_settings()?;
    let get = |key| lookup(&file, key);
    let retries = get("MAX_RETRIES");
    let retries = retries.trim();
    ensure!(
        retries.bytes().all(|b| b.is_ascii_digit()),
        "MAX_RETRIES должен быть неотрицательным целым числом"
    );
    let retries = retries.trim_start_matches('0');
    let retries = if retries.is_empty() {
        0
    } else {
        retries.parse::<usize>().unwrap_or(3).min(3)
    };
    let raw = get("DOWNLOAD_DIR");
    let raw = raw.trim();
    ensure!(
        !raw.contains(['\n', '\r', '\0']),
        "Недопустимый путь загрузки"
    );
    if !cfg!(windows) {
        ensure!(
            !raw.starts_with('\\') && raw.as_bytes().get(1) != Some(&b':'),
            "Путь Windows можно использовать только при запуске на Windows"
        );
    }
    let path = if raw == "~" || raw.starts_with("~/") {
        let home = env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .context("Домашняя папка не задана")?;
        PathBuf::from(home).join(raw.strip_prefix("~/").unwrap_or(""))
    } else {
        PathBuf::from(raw)
    };
    let absolute = std::path::absolute(path_or_current(&path))?;
    let base = canonical_parent(&absolute)?;
    ensure!(
        !base.exists() || base.is_dir(),
        "Путь загрузки указывает на файл"
    );
    let verify = match get("VERIFY_TLS").trim().to_ascii_lowercase().as_str() {
        "" | "true" => true,
        "false" => false,
        _ => anyhow::bail!("VERIFY_TLS должен быть true или false"),
    };
    Ok(Settings {
        credentials: (get("CLIENT_ID"), get("CLIENT_SECRET")),
        base,
        cutoff: date(get("MODIFIED_SINCE").trim())?,
        retries,
        verify,
    })
}

fn path_or_current(path: &Path) -> &Path {
    if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    }
}

fn canonical_parent(path: &Path) -> Result<PathBuf> {
    if let Ok(existing) = path.canonicalize() {
        return Ok(existing);
    }
    let parent = path
        .parent()
        .context("Не удалось разрешить папку загрузки")?;
    let mut base = canonical_parent(parent)?;
    if let Some(name) = path.file_name() {
        base.push(name);
    } else if path.components().next_back() == Some(std::path::Component::ParentDir) {
        base.pop();
    }
    Ok(base)
}

fn save(values: &[(&str, String)]) -> Result<()> {
    let destination = Path::new(".env");
    crate::paths::safe(destination)?;
    let source = match fs::read_to_string(destination) {
        Ok(source) => source,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    let mut temp = tempfile::NamedTempFile::new_in(".")?;
    for line in source.lines() {
        let key = line
            .trim_start()
            .strip_prefix("export ")
            .unwrap_or(line.trim_start())
            .split_once('=')
            .map(|(key, _)| key.trim_end());
        if !values.iter().any(|(name, _)| Some(*name) == key) {
            writeln!(temp, "{line}")?;
        }
    }
    for (key, value) in values {
        ensure!(
            !value.contains(['\n', '\r', '\0']),
            "Значение должно быть одной строкой"
        );
        writeln!(
            temp,
            "{key}='{}'",
            value.replace('\\', "\\\\").replace('\'', "\\'")
        )?;
    }
    temp.as_file().sync_all()?;
    temp.persist(destination)?;
    Ok(())
}

pub fn configure_credentials() -> Result<()> {
    let file = file_settings()?;
    let old_id = lookup(&file, "CLIENT_ID");
    let id: String = Input::new()
        .with_prompt("CLIENT_ID")
        .default(old_id)
        .interact_text()?;
    let secret = Password::new()
        .with_prompt("CLIENT_SECRET")
        .allow_empty_password(true)
        .interact()?;
    let secret = if secret.is_empty() {
        lookup(&file, "CLIENT_SECRET")
    } else {
        secret
    };
    ensure!(
        !id.is_empty() && !secret.is_empty(),
        "Укажите CLIENT_ID и CLIENT_SECRET"
    );
    save(&[("CLIENT_ID", id), ("CLIENT_SECRET", secret)])
}

pub fn settings_menu() -> Result<()> {
    let options = [
        "Настроить CLIENT_ID и CLIENT_SECRET",
        "Настроить количество повторов",
        "Настроить папку загрузки",
        "Настроить дату начала выгрузки",
        "Настройки соединения",
        "Назад",
    ];
    loop {
        match Select::new().items(options).default(0).interact_opt()? {
            Some(0) => configure_credentials()?,
            Some(1) => {
                let retries = Select::new()
                    .with_prompt("Повторы")
                    .items(["0", "1", "2", "3"])
                    .default(0)
                    .interact()?;
                save(&[("MAX_RETRIES", retries.to_string())])?;
            }
            Some(2) => edit("DOWNLOAD_DIR", "Папка загрузки (пусто — рабочая папка)")?,
            Some(3) => edit(
                "MODIFIED_SINCE",
                "Дата начала (yyyy-mm-dd, пусто — без фильтра)",
            )?,
            Some(4) => {
                let index = Select::new()
                    .with_prompt("Проверять TLS")
                    .items(["Да", "Нет"])
                    .default(0)
                    .interact()?;
                save(&[("VERIFY_TLS", (index == 0).to_string())])?;
            }
            _ => return Ok(()),
        }
    }
}

fn edit(key: &str, prompt: &str) -> Result<()> {
    let value: String = Input::new()
        .with_prompt(prompt)
        .allow_empty(true)
        .interact_text()?;
    if key == "MODIFIED_SINCE" {
        date(value.trim())?;
    }
    save(&[(key, value)])
}

pub fn has_credentials() -> Result<bool> {
    let file = file_settings()?;
    Ok(["CLIENT_ID", "CLIENT_SECRET"]
        .iter()
        .all(|key| !lookup(&file, key).is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cutoff_matches_original() -> Result<()> {
        assert_eq!(
            date("2024-02-29")?.unwrap().to_rfc3339(),
            "2024-02-29T00:00:01+03:00"
        );
        assert!(date("2025-02-29").is_err());
        assert!(date("2025-2-01").is_err());
        Ok(())
    }
    #[test]
    fn dotenv_preserves_literal_dollars_and_backslashes() -> Result<()> {
        let sample = r#"CLIENT_ID=literal${UNSET} # a comment
CLIENT_SECRET='a$word\'s\\b'
DOWNLOAD_DIR=C:\Backups Today
"#;
        let values = parse_settings(sample)?;
        assert_eq!(values["CLIENT_ID"], "literal${UNSET}");
        assert_eq!(values["CLIENT_SECRET"], r"a$word's\b");
        assert_eq!(values["DOWNLOAD_DIR"], r"C:\Backups Today");
        Ok(())
    }
}
