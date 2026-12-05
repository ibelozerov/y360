//! Persistent Python-compatible path assignments and destination locking.
use anyhow::{Context, Result, ensure};
use disk_downloader::{normalize_name, shorten_name};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use unicode_casefold::UnicodeCaseFold;

type Parts = Vec<String>;

#[derive(Serialize, Deserialize)]
struct Entry {
    remote: Parts,
    local: Parts,
}

#[derive(Serialize, Deserialize)]
struct State {
    version: u8,
    paths: Vec<Entry>,
}

pub struct Paths {
    root: PathBuf,
    state: PathBuf,
    names: BTreeMap<Parts, Parts>,
    used: HashSet<(Parts, String)>,
    loaded: bool,
    _lock: Option<File>,
}

pub fn safe(path: &Path) -> Result<()> {
    for component in path.ancestors() {
        if component.as_os_str().is_empty() {
            continue;
        }
        match fs::symlink_metadata(component) {
            Ok(meta) => {
                let unsafe_link = meta.file_type().is_symlink();
                #[cfg(windows)]
                let unsafe_link = {
                    use std::os::windows::fs::MetadataExt;
                    unsafe_link || meta.file_attributes() & 0x400 != 0
                };
                ensure!(
                    !unsafe_link,
                    "Ссылка или точка перенаправления в пути: {}",
                    component.display()
                );
                ensure!(
                    component == path || meta.is_dir(),
                    "Родительский путь не каталог: {}",
                    component.display()
                );
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

pub fn remote_parts(path: &str) -> Result<Parts> {
    let path = path.strip_prefix("disk:").unwrap_or(path);
    ensure!(path.starts_with('/'), "Ожидался абсолютный путь Диска");
    let path = path.trim_matches('/');
    if path.is_empty() {
        return Ok(vec![]);
    }
    let parts: Parts = path.split('/').map(str::to_owned).collect();
    ensure!(
        parts.iter().all(|s| !s.is_empty() && !s.contains('\0')),
        "Некорректный путь Диска"
    );
    Ok(parts)
}

fn fold(name: &str) -> String {
    name.case_fold().collect()
}

fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn joined(root: &Path, parts: &[String]) -> PathBuf {
    let mut path = root.to_path_buf();
    path.extend(parts);
    path
}

impl Paths {
    pub fn open(root: PathBuf, state_parent: &Path, write: bool, wait: Duration) -> Result<Self> {
        safe(&root)?;
        let dir = state_parent.join(".disk-downloader");
        let relative = root.strip_prefix(state_parent)?;
        let root_scope = relative.as_os_str().is_empty();
        let scope = if root_scope {
            ".".into()
        } else {
            relative.to_string_lossy()
        };
        let state = dir.join(format!("{:x}.json", Sha256::digest(scope.as_bytes())));
        safe(&state)?;
        let lock = if write {
            fs::create_dir_all(&dir)?;
            let lock_path = state.with_extension("lock");
            safe(&lock_path)?;
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(lock_path)?;
            let start = Instant::now();
            loop {
                match file.try_lock() {
                    Ok(()) => break,
                    Err(std::fs::TryLockError::WouldBlock) if start.elapsed() < wait => {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    Err(error) => {
                        return Err(error).context("Не удалось заблокировать карту путей");
                    }
                }
            }
            Some(file)
        } else {
            None
        };
        let mut paths = Self {
            root,
            state,
            names: BTreeMap::from([(vec![], vec![])]),
            used: HashSet::new(),
            loaded: false,
            _lock: lock,
        };
        if root_scope {
            paths.used.insert((vec![], ".disk-downloader".into()));
        }
        paths.load()?;
        Ok(paths)
    }

    fn load(&mut self) -> Result<()> {
        if !exists(&self.state)? {
            return Ok(());
        }
        let mut state: State = serde_json::from_reader(File::open(&self.state)?)?;
        ensure!(state.version == 1, "Неизвестная версия карты путей");
        state.paths.sort_by_key(|entry| entry.remote.len());
        for entry in state.paths {
            let len = entry.remote.len();
            ensure!(
                len > 0
                    && len == entry.local.len()
                    && entry
                        .remote
                        .iter()
                        .all(|s| !s.is_empty() && !s.contains(['/', '\0']))
                    && entry.local.iter().all(|s| normalize_name(s) == *s),
                "Некорректная запись карты путей"
            );
            let parent = &entry.local[..len - 1];
            ensure!(
                self.names
                    .get(&entry.remote[..len - 1])
                    .is_some_and(|p| p == parent)
                    && self
                        .used
                        .insert((parent.to_vec(), fold(&entry.local[len - 1])))
                    && self.names.insert(entry.remote, entry.local).is_none(),
                "Конфликт в карте путей"
            );
        }
        self.loaded = true;
        Ok(())
    }

    pub fn prepare<'a>(&mut self, remotes: impl IntoIterator<Item = &'a str>) -> Result<()> {
        let mut keys = BTreeSet::new();
        for path in remotes {
            let parts = remote_parts(path)?;
            for depth in 1..=parts.len() {
                keys.insert(parts[..depth].to_vec());
            }
        }
        let mut counts = HashMap::new();
        for key in &keys {
            let (last, parent) = key.split_last().expect("nonempty path");
            *counts
                .entry((parent, fold(&normalize_name(last))))
                .or_insert(0) += 1;
        }
        for key in &keys {
            if self.names.contains_key(key) {
                continue;
            }
            let (last, parent) = key.split_last().expect("nonempty path");
            let local = self.names[parent].clone();
            let base = normalize_name(last);
            let protect = self.loaded || base != *last || counts[&(parent, fold(&base))] > 1;
            let digest = format!("{:x}", Sha256::digest(key.join("/").as_bytes()));
            let mut name = base.clone();
            let mut attempt = 0;
            while self.used.contains(&(local.clone(), fold(&name)))
                || (protect && exists(&joined(&self.root, &local).join(&name))?)
            {
                attempt += 1;
                let suffix = if attempt == 1 {
                    format!("__{}", &digest[..8])
                } else {
                    format!("__{}_{attempt}", &digest[..8])
                };
                name = shorten_name(&base, &suffix);
            }
            self.used.insert((local.clone(), fold(&name)));
            let mut assigned = local;
            assigned.push(name);
            self.names.insert(key.clone(), assigned);
        }
        Ok(())
    }

    pub fn save(&self) -> Result<()> {
        ensure!(
            self._lock.is_some(),
            "Карта путей открыта только для чтения"
        );
        safe(&self.state)?;
        let mut temp =
            tempfile::NamedTempFile::new_in(self.state.parent().expect("state directory"))?;
        let state = State {
            version: 1,
            paths: self
                .names
                .iter()
                .filter(|(remote, _)| !remote.is_empty())
                .map(|(remote, local)| Entry {
                    remote: remote.clone(),
                    local: local.clone(),
                })
                .collect(),
        };
        serde_json::to_writer(&mut temp, &state)?;
        temp.as_file().sync_all()?;
        temp.persist(&self.state)?;
        Ok(())
    }

    pub fn get(&self, remote: &str) -> Result<PathBuf> {
        let parts = remote_parts(remote)?;
        let local = self.names.get(&parts).context("Путь отсутствует в карте")?;
        Ok(joined(&self.root, local))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapping_round_trip_and_lock() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let mut paths = Paths::open(root.clone(), &root, true, Duration::ZERO)?;
        paths.prepare(["/A/x?.txt", "/a/X_.txt", "/.disk-downloader"])?;
        let first = paths.get("/A/x?.txt")?;
        let second = paths.get("/a/X_.txt")?;
        assert_ne!(first, second);
        assert_ne!(
            paths.get("/.disk-downloader")?,
            root.join(".disk-downloader")
        );
        paths.save()?;
        assert!(Paths::open(root.clone(), &root, true, Duration::ZERO).is_err());
        let read = Paths::open(root.clone(), &root, false, Duration::ZERO)?;
        assert_eq!(read.get("/A/x?.txt")?, first);
        assert_eq!(read.get("/a/X_.txt")?, second);
        assert!(read.save().is_err());
        drop(paths);
        assert!(Paths::open(root.clone(), &root, true, Duration::ZERO).is_ok());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_in_destination() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        std::os::unix::fs::symlink(root.join("absent"), root.join("redirect"))?;
        assert!(safe(&root.join("redirect")).is_err());
        assert!(safe(&root.join("redirect/file")).is_err());
        Ok(())
    }
}

#[cfg(test)]
mod parity {
    use super::*;

    #[derive(Deserialize)]
    struct Case {
        seed: usize,
        paths: BTreeMap<String, String>,
    }

    #[test]
    fn compares_with_python_reference_when_supplied() -> Result<()> {
        let Some(fixture) = std::env::var_os("DISK_DOWNLOADER_PARITY_FIXTURE") else {
            return Ok(());
        };
        let cases: Vec<Case> = serde_json::from_reader(File::open(fixture)?)?;
        ensure!(!cases.is_empty(), "Пустая выборка для сравнения");
        for case in cases {
            let dir = tempfile::tempdir()?;
            let root = dir.path().canonicalize()?;
            let mut paths = Paths::open(root.clone(), &root, false, Duration::ZERO)?;
            paths.prepare(case.paths.keys().map(String::as_str))?;
            for (remote, expected) in case.paths {
                assert_eq!(
                    paths.get(&remote)?.strip_prefix(&root)?,
                    Path::new(&expected),
                    "seed {}, path {remote}",
                    case.seed
                );
            }
        }
        Ok(())
    }
}
