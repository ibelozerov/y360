//! Per-run diagnostic log with no request URLs or payloads.
use anyhow::Result;
use chrono::Local;
use std::fmt;
use std::fs::{File, OpenOptions, create_dir_all};
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

static LOG: OnceLock<Mutex<File>> = OnceLock::new();

pub fn start() -> Result<()> {
    let dir = Path::new("logs");
    crate::paths::safe(dir)?;
    create_dir_all(dir)?;
    let timestamp = Local::now().format("%Y-%m-%d_%H-%M-%S_%6f");
    for suffix in 0.. {
        let path = dir.join(format!("downloader_{timestamp}_{suffix}.log"));
        match OpenOptions::new().create_new(true).write(true).open(path) {
            Ok(file) => {
                let _ = LOG.set(Mutex::new(file));
                record(format_args!("Версия {}", env!("CARGO_PKG_VERSION")));
                return Ok(());
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    unreachable!("unbounded filename suffix")
}

pub fn record(message: fmt::Arguments<'_>) {
    if let Some(log) = LOG.get()
        && let Ok(mut file) = log.lock()
    {
        let _ = writeln!(
            file,
            "{} - {message}",
            Local::now().format("%Y-%m-%d %H:%M:%S%.3f")
        );
    }
}
