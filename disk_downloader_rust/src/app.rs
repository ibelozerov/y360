//! Run downloads and read-only estimates using the same path assignments.
use crate::{
    api::{self, Disk, Kind, Resource},
    paths::{Paths, safe},
    transfer::{self, Match},
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, FixedOffset, Local};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

pub struct Task {
    pub identifiers: Vec<String>,
    pub reader: Option<String>,
    pub estimate: bool,
    pub batch: bool,
}

pub struct Settings {
    pub credentials: (String, String),
    pub base: PathBuf,
    pub cutoff: Option<DateTime<FixedOffset>>,
    pub retries: usize,
    pub verify: bool,
}

#[derive(Default)]
struct Counts {
    files: usize,
    bytes: u64,
    existing: usize,
    dated: usize,
    errors: usize,
}

struct Progress {
    last: Mutex<Instant>,
    interval: Duration,
}

impl Progress {
    fn show(&self, phase: &str, processed: usize) {
        let mut last = self.last.lock().expect("progress mutex");
        if last.elapsed() >= self.interval {
            eprintln!("{phase}: {processed}");
            crate::run_log::record(format_args!("{phase}: {processed}"));
            *last = Instant::now();
        }
    }
}

pub fn execute(task: Task, settings: Settings, interval: Duration) -> Result<bool> {
    let (id, secret) = &settings.credentials;
    ensure!(
        !id.is_empty() && !secret.is_empty(),
        "Укажите CLIENT_ID и CLIENT_SECRET в .env или окружении"
    );
    let clients = api::clients(settings.verify)?;
    let base = if task.reader.is_some() {
        settings.base.join("shared")
    } else {
        settings.base.clone()
    };
    let write = !task.estimate;
    let wait = if task.reader.is_some() {
        Duration::from_secs(30)
    } else {
        Duration::ZERO
    };
    let mut destinations = Paths::open(base.clone(), &base, write, wait)?;
    let keys: Vec<_> = task.identifiers.iter().map(|s| format!("/{s}")).collect();
    destinations.prepare(keys.iter().map(String::as_str))?;
    if write {
        destinations.save()?;
    }
    let roots: Vec<_> = keys
        .iter()
        .map(|key| destinations.get(key))
        .collect::<Result<_>>()?;
    if task.reader.is_some() {
        drop(destinations);
    }
    let mut report = if task.estimate && task.batch {
        Some(report()?)
    } else {
        None
    };
    let mut success = true;
    for (identifier, root) in task.identifiers.iter().zip(roots) {
        let email = task.reader.as_deref().unwrap_or(identifier);
        let hash = task.reader.as_ref().map(|_| identifier.as_str());
        let disk = Disk::new(&clients, email, (id, secret), hash, settings.retries);
        let progress = Progress {
            last: Mutex::new(Instant::now()),
            interval,
        };
        let (counts, error) = match process(&disk, root, &base, write, settings.cutoff, &progress) {
            Ok(counts) => (counts, String::new()),
            Err(error) => (
                Counts {
                    errors: 1,
                    ..Counts::default()
                },
                format!("{error:#}"),
            ),
        };
        success &= counts.errors == 0;
        let status = if counts.errors == 0 {
            "готово"
        } else if task.estimate {
            "неполная оценка"
        } else {
            "ошибка"
        };
        if !error.is_empty() {
            eprintln!("{identifier}: {error}");
            crate::run_log::record(format_args!("{identifier}: {error}"));
        }
        crate::run_log::record(format_args!(
            "{identifier}: {status}; обработано {}; уже скачано {}; по дате {}; ошибок {}",
            counts.files, counts.existing, counts.dated, counts.errors
        ));
        if task.estimate {
            println!(
                "Оценка {identifier}: {status}\nФайлов к загрузке: {} | объём: {} байт\nУже скачано: {} | пропущено по дате: {} | ошибок: {}",
                counts.files, counts.bytes, counts.existing, counts.dated, counts.errors
            );
        } else {
            println!(
                "{identifier}: {status} | скачано: {} | уже скачано: {} | пропущено по дате: {} | ошибок: {}",
                counts.files, counts.existing, counts.dated, counts.errors
            );
        }
        if let Some(writer) = &mut report {
            let date = settings.cutoff.map(|d| d.to_rfc3339()).unwrap_or_default();
            writer.write_record([
                if hash.is_some() {
                    "общий"
                } else {
                    "личный"
                },
                &csv_cell(email),
                &csv_cell(hash.unwrap_or("")),
                &date,
                &counts.files.to_string(),
                &counts.bytes.to_string(),
                &counts.existing.to_string(),
                &counts.dated.to_string(),
                status,
                &counts.errors.to_string(),
                &csv_cell(&error),
            ])?;
            writer.flush()?;
        }
    }
    Ok(success)
}

fn csv_cell(value: &str) -> String {
    if value
        .trim_start()
        .starts_with(['=', '+', '-', '@', '\r', '\n', '\t'])
    {
        format!("'{value}")
    } else {
        value.into()
    }
}

fn report() -> Result<csv::Writer<fs::File>> {
    let dir = Path::new("estimates");
    safe(dir)?;
    fs::create_dir_all(dir)?;
    let path = dir.join(
        Local::now()
            .format("estimate_%Y-%m-%d_%H-%M-%S_%6f.csv")
            .to_string(),
    );
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)?;
    file.write_all(b"\xef\xbb\xbf")?;
    let mut writer = csv::WriterBuilder::new().delimiter(b';').from_writer(file);
    writer.write_record([
        "Тип диска",
        "Email",
        "VDHASH",
        "Дата изменения от",
        "Файлов к загрузке",
        "Объем к загрузке, байт",
        "Уже скачано, файлов",
        "Пропущено по дате, файлов",
        "Статус",
        "Ошибок",
        "Описание",
    ])?;
    writer.flush()?;
    println!("Отчёт оценки: {}", path.display());
    Ok(writer)
}

fn process(
    disk: &Disk<'_>,
    root: PathBuf,
    base: &Path,
    write: bool,
    cutoff: Option<DateTime<FixedOffset>>,
    progress: &Progress,
) -> Result<Counts> {
    let mut paths = Paths::open(root.clone(), base, write, Duration::ZERO)?;
    disk.check()?;
    let (resources, errors) = disk.list(|n| progress.show("Найдено ресурсов", n));
    let mut counts = Counts {
        errors,
        ..Counts::default()
    };
    if errors != 0 && resources.is_empty() {
        return Ok(counts);
    }
    paths.prepare(resources.iter().map(|r| r.path.as_str()))?;
    if write {
        paths.save()?;
        fs::create_dir_all(&root)?;
    }
    let mut jobs = Vec::new();
    for item in &resources {
        let local = paths.get(&item.path)?;
        if item.kind == Kind::Dir {
            if write && let Err(error) = safe(&local).and_then(|()| Ok(fs::create_dir_all(&local)?))
            {
                eprintln!("Не удалось создать каталог ({error:#})");
                counts.errors += 1;
            }
            continue;
        }
        if let Some(cutoff) = cutoff {
            match item
                .modified
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            {
                Some(modified) if modified < cutoff => {
                    counts.dated += 1;
                    continue;
                }
                Some(_) => {}
                None => {
                    eprintln!("Некорректная дата изменения файла");
                    counts.errors += 1;
                    continue;
                }
            }
        }
        jobs.push((local, item));
    }
    let next = AtomicUsize::new(0);
    let completed = AtomicUsize::new(0);
    let results = Mutex::new(&mut counts);
    std::thread::scope(|scope| {
        for _ in 0..jobs.len().min(10) {
            scope.spawn(|| {
                while let Some((path, item)) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let result = handle(disk, path, item, write);
                    let mut counts = results.lock().expect("results mutex");
                    match result {
                        Ok(None) => counts.existing += 1,
                        Ok(Some(bytes)) => {
                            counts.files += 1;
                            counts.bytes = counts.bytes.saturating_add(bytes);
                        }
                        Err(error) => {
                            eprintln!("Ошибка обработки файла ({error:#})");
                            counts.errors += 1;
                        }
                    }
                    drop(counts);
                    progress.show(
                        "Обработано файлов",
                        completed.fetch_add(1, Ordering::Relaxed) + 1,
                    );
                }
            });
        }
    });
    Ok(counts)
}

fn handle(disk: &Disk<'_>, path: &Path, item: &Resource, write: bool) -> Result<Option<u64>> {
    match transfer::matches(path, item)? {
        Match::Complete => return Ok(None),
        Match::Unknown => anyhow::bail!("Недостаточно данных для проверки существующего файла"),
        Match::MissingOrDifferent => {}
    }
    if write {
        transfer::pull(disk, path, item)?;
        Ok(Some(0))
    } else {
        Ok(Some(item.size.context("Размер файла отсутствует")?))
    }
}
