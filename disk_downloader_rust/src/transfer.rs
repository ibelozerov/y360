//! Streaming integrity checks and atomic installation of downloaded files.
use crate::{
    api::{Disk, Resource},
    paths::safe,
};
use anyhow::{Context, Result, ensure};
use md5::Md5;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Match {
    MissingOrDifferent,
    Complete,
    Unknown,
}

fn checksum<D: Digest + io::Write>(path: &Path) -> Result<String> {
    let mut digest = D::new();
    io::copy(&mut File::open(path)?, &mut digest)?;
    Ok(digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

pub fn matches(path: &Path, resource: &Resource) -> Result<Match> {
    safe(path)?;
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Match::MissingOrDifferent),
        Err(error) => return Err(error.into()),
    };
    ensure!(meta.is_file(), "Целевой путь не обычный файл");
    if resource.size.is_some_and(|expected| meta.len() != expected) {
        return Ok(Match::MissingOrDifferent);
    }
    let sha = resource.sha256.as_deref().filter(|s| !s.is_empty());
    let md5 = resource.md5.as_deref().filter(|s| !s.is_empty());
    let compared = match (sha, md5) {
        (Some(expected), _) => {
            ensure!(
                expected.len() == 64 && expected.bytes().all(|b| b.is_ascii_hexdigit()),
                "Некорректная SHA-256"
            );
            checksum::<Sha256>(path)?.eq_ignore_ascii_case(expected)
        }
        (None, Some(expected)) => {
            ensure!(
                expected.len() == 32 && expected.bytes().all(|b| b.is_ascii_hexdigit()),
                "Некорректная MD5"
            );
            checksum::<Md5>(path)?.eq_ignore_ascii_case(expected)
        }
        (None, None) => {
            return Ok(if resource.size.is_some() {
                Match::Complete
            } else {
                Match::Unknown
            });
        }
    };
    Ok(if compared {
        Match::Complete
    } else {
        Match::MissingOrDifferent
    })
}

#[derive(Debug)]
struct RetryDownload(&'static str);

impl std::fmt::Display for RetryDownload {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(self.0)
    }
}

impl std::error::Error for RetryDownload {}

pub fn pull(disk: &Disk<'_>, path: &Path, resource: &Resource) -> Result<()> {
    for attempt in 0..=disk.retries {
        match pull_once(disk, path, resource) {
            Ok(()) => return Ok(()),
            Err(error) if attempt == disk.retries || !error.is::<RetryDownload>() => {
                return Err(error);
            }
            Err(_) => std::thread::sleep(crate::api::backoff(attempt, Duration::ZERO)),
        }
    }
    unreachable!("all attempts return a result")
}

fn pull_once(disk: &Disk<'_>, path: &Path, resource: &Resource) -> Result<()> {
    let body = disk.download(&resource.path)?;
    install(path, resource, body)
}

fn install(path: &Path, resource: &Resource, mut body: impl io::Read) -> Result<()> {
    safe(path)?;
    let parent = path.parent().context("Целевой путь без каталога")?;
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::Builder::new()
        .prefix(".disk-download-")
        .suffix(".part")
        .tempfile_in(parent)?;
    io::copy(&mut body, temp.as_file_mut())
        .map_err(|_| RetryDownload("Поток скачивания прерван"))?;
    temp.as_file().sync_all()?;
    if matches(temp.path(), resource)? == Match::MissingOrDifferent {
        return Err(RetryDownload("Размер или контрольная сумма не совпадает").into());
    }
    safe(path)?;
    temp.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Kind;

    #[test]
    fn checks_size_and_checksum() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let temp = tempfile::NamedTempFile::new_in(dir.path().canonicalize()?)?;
        fs::write(temp.path(), b"abc")?;
        let mut resource = Resource {
            path: "/abc".into(),
            kind: Kind::File,
            size: Some(3),
            sha256: None,
            md5: Some("900150983CD24FB0D6963F7D28E17F72".into()),
            modified: None,
        };
        assert_eq!(matches(temp.path(), &resource)?, Match::Complete);
        resource.size = Some(2);
        assert_eq!(matches(temp.path(), &resource)?, Match::MissingOrDifferent);
        resource.size = None;
        resource.md5 = None;
        assert_eq!(matches(temp.path(), &resource)?, Match::Unknown);
        Ok(())
    }
    #[test]
    fn replaces_only_after_verification() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let path = root.join("abc");
        fs::write(&path, b"old")?;
        let resource = Resource {
            path: "/abc".into(),
            kind: Kind::File,
            size: Some(3),
            sha256: None,
            md5: Some("900150983CD24FB0D6963F7D28E17F72".into()),
            modified: None,
        };
        assert!(install(&path, &resource, &b"bad"[..]).is_err());
        assert_eq!(fs::read(&path)?, b"old");
        assert_eq!(fs::read_dir(&root)?.count(), 1);
        install(&path, &resource, &b"abc"[..])?;
        assert_eq!(fs::read(&path)?, b"abc");
        Ok(())
    }
}
