//! Command-line routing, CSV inputs and terminal settings.
use crate::{
    app::{self, Task},
    settings::{configure_credentials, has_credentials, settings, settings_menu},
};
use anyhow::{Context, Result, ensure};
use clap::Parser;
use dialoguer::{Input, Select};
use regex::Regex;
use std::collections::HashSet;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

#[derive(Debug)]
pub struct InputError(String);

impl std::fmt::Display for InputError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.0)
    }
}

impl std::error::Error for InputError {}

#[derive(Parser)]
#[command(version, about = "Download personal or shared Yandex Disks")]
struct Cli {
    #[arg(long, conflicts_with_all = ["email", "vdhash", "vdhash_csv", "configure"], value_name = "PATH")]
    csv: Option<PathBuf>,
    #[arg(long, requires = "email", conflicts_with_all = ["vdhash_csv", "configure"], value_name = "HASH")]
    vdhash: Option<String>,
    #[arg(
        long,
        requires = "email",
        conflicts_with = "configure",
        value_name = "PATH"
    )]
    vdhash_csv: Option<PathBuf>,
    #[arg(long, conflicts_with_all = ["email", "estimate"])]
    configure: bool,
    #[arg(long)]
    email: Option<String>,
    #[arg(long)]
    estimate: bool,
    #[arg(long, default_value = "30", value_name = "SECONDS", value_parser = interval)]
    status_interval: Duration,
}

fn interval(value: &str) -> std::result::Result<Duration, String> {
    let duration = value
        .parse::<f64>()
        .ok()
        .and_then(|n| Duration::try_from_secs_f64(n).ok());
    duration
        .filter(|n| !n.is_zero())
        .ok_or_else(|| "Ожидается положительный интервал в секундах".into())
}

fn validate(value: &str, hash: bool) -> Result<String> {
    static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^[^@\s<>"\\/,;\x00-\x1f\x7f]+@[^@\s<>"\\/,;\x00-\x1f\x7f]+$"#)
            .expect("email regex")
    });
    let value = value.trim();
    if hash {
        ensure!(
            !value.is_empty()
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "Invalid VDHASH; use the disk ID from /vd/<VDHASH>/ in its URL"
        );
    } else {
        ensure!(EMAIL.is_match(value), "Invalid email address");
    }
    Ok(value.into())
}

fn delimiter(first: &str) -> u8 {
    let mut quoted = false;
    for byte in first.bytes() {
        match byte {
            b'"' => quoted = !quoted,
            b',' | b';' if !quoted => return byte,
            _ => {}
        }
    }
    b','
}

fn read_csv(path: &Path, hash: bool) -> Result<Vec<String>> {
    let content = fs::read_to_string(path).context("Не удалось прочитать CSV в UTF-8")?;
    let content = content.trim_start_matches('\u{feff}');
    let first = content
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    parse_csv(content, hash, delimiter(first))
}

fn parse_csv(content: &str, hash: bool, separator: u8) -> Result<Vec<String>> {
    use unicode_casefold::UnicodeCaseFold;
    let field = if hash { "vdhash" } else { "email" };
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(separator)
        .from_reader(content.as_bytes());
    let mut column = None;
    let mut first_row = true;
    let mut seen = HashSet::new();
    let mut values = Vec::new();
    for row in reader.records() {
        let row = row?;
        if row.iter().all(|cell| cell.trim().is_empty()) {
            continue;
        }
        let line = row.position().map_or(0, |p| p.line());
        if first_row {
            first_row = false;
            let mut columns = row
                .iter()
                .enumerate()
                .filter(|(_, s)| s.trim().to_ascii_lowercase().replace('_', "") == field);
            column = columns.next().map(|(index, _)| index);
            ensure!(
                columns.next().is_none(),
                "CSV contains more than one {field} column"
            );
            if column.is_some() {
                continue;
            }
        }
        ensure!(
            column.is_some() || row.len() == 1,
            "CSV line {line}: expected one {field} or a {field} column header"
        );
        let value = row
            .get(column.unwrap_or(0))
            .with_context(|| format!("CSV line {line}: missing {field} column"))?;
        let value = validate(value, hash)
            .map_err(|_| anyhow::anyhow!("CSV line {line}: invalid or empty {field}"))?;
        let key = if hash {
            value.clone()
        } else {
            value.case_fold().collect()
        };
        if seen.insert(key) {
            values.push(value);
        }
    }
    ensure!(!values.is_empty(), "CSV contains no entries");
    Ok(values)
}

fn task(cli: &Cli) -> Result<Option<Task>> {
    let (identifiers, reader, batch) = match (&cli.email, &cli.csv, &cli.vdhash, &cli.vdhash_csv) {
        (Some(email), _, Some(hash), _) => (
            vec![validate(hash, true)?],
            Some(validate(email, false)?),
            false,
        ),
        (Some(email), _, _, Some(path)) => {
            (read_csv(path, true)?, Some(validate(email, false)?), true)
        }
        (Some(email), _, _, _) => (vec![validate(email, false)?], None, false),
        (_, Some(path), _, _) => (read_csv(path, false)?, None, true),
        _ => {
            ensure!(
                !cli.estimate,
                "--estimate требует --email, --csv или --email с --vdhash / --vdhash-csv"
            );
            return Ok(None);
        }
    };
    Ok(Some(Task {
        identifiers,
        reader,
        batch,
        estimate: cli.estimate,
    }))
}

fn input<T>(value: Result<T>) -> Result<T> {
    value.map_err(|error| InputError(format!("{error:#}")).into())
}

pub fn run() -> Result<bool> {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let code = error.exit_code();
            error.print()?;
            crate::run_log::record(format_args!("Разбор аргументов завершён; код: {code}"));
            std::process::exit(code);
        }
    };
    if cli.configure {
        input(terminal_required())?;
        configure_credentials()?;
        return Ok(true);
    }
    if let Some(task) = input(task(&cli))? {
        return app::execute(task, input(settings())?, cli.status_interval);
    }
    input(terminal_required())?;
    menu(cli.status_interval)
}

fn terminal_required() -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "Menu requires a terminal; use --email, --csv or --email with --vdhash / --vdhash-csv"
    );
    Ok(())
}

fn menu(interval: Duration) -> Result<bool> {
    let choices = [
        "Личный Диск",
        "Личные Диски из CSV",
        "Общий Диск",
        "Общие Диски из CSV",
        "Оценить объём загрузки",
        "Настройки",
        "Выход",
    ];
    loop {
        let Some(mut action) = Select::new().items(choices).default(0).interact_opt()? else {
            return Ok(true);
        };
        let estimate = action == 4;
        if estimate {
            let Some(mode) = Select::new()
                .items(&choices[..4])
                .default(0)
                .interact_opt()?
            else {
                continue;
            };
            action = mode;
        }
        if action == 6 {
            return Ok(true);
        }
        let outcome = if action == 5 {
            settings_menu()
        } else {
            menu_task(action, estimate, interval)
        };
        if let Err(error) = outcome {
            eprintln!("{error:#}");
        }
    }
}

fn menu_task(action: usize, estimate: bool, interval: Duration) -> Result<()> {
    let ask = |prompt| Input::<String>::new().with_prompt(prompt).interact_text();
    let (identifiers, reader, batch) = match action {
        0 => (vec![validate(&ask("Email")?, false)?], None, false),
        1 => (read_csv(Path::new(&ask("Путь к CSV")?), false)?, None, true),
        2 => (
            vec![validate(&ask("VDHASH")?, true)?],
            Some(validate(&ask("Email читателя")?, false)?),
            false,
        ),
        _ => (
            read_csv(Path::new(&ask("Путь к CSV")?), true)?,
            Some(validate(&ask("Email читателя")?, false)?),
            true,
        ),
    };
    if !has_credentials()? {
        configure_credentials()?;
    }
    app::execute(
        Task {
            identifiers,
            reader,
            estimate,
            batch,
        },
        settings()?,
        interval,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_preserves_order_and_hash_case() -> Result<()> {
        assert_eq!(
            parse_csv(
                "name;email\nA;A@example.org\nB;a@example.org\n",
                false,
                b';'
            )?,
            ["A@example.org"]
        );
        assert_eq!(parse_csv("vd_hash\nAb\naB\n", true, b',')?, ["Ab", "aB"]);
        assert!(parse_csv("email,email\na@b,a@b\n", false, b',').is_err());
        Ok(())
    }
}
