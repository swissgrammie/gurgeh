use std::io::Write;
use std::path::{Component, Path, PathBuf};

use crate::{Result, StorageError, StorageLayout};

/// Local, write-once files for a team's verified log and publication outbox.
#[derive(Debug)]
pub struct TeamStore {
    layout: StorageLayout,
    team: String,
}

fn component(value: &str) -> Result<&str> {
    let mut parts = Path::new(value).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(_)), None) => Ok(value),
        _ => Err(StorageError::io(
            value,
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "expected one path component",
            ),
        )),
    }
}

impl TeamStore {
    pub fn new(layout: StorageLayout, team: &str) -> Result<Self> {
        Ok(Self {
            layout,
            team: component(team)?.to_owned(),
        })
    }

    pub fn save_own(&self, seq: u64, entry: &serde_json::Value) -> Result<()> {
        Self::save_json(&self.layout.team_feed_dir(&self.team), seq, entry)
    }

    pub fn save_peer(&self, device: &str, seq: u64, entry: &serde_json::Value) -> Result<()> {
        Self::save_json(
            &self.layout.team_peer_dir(&self.team, component(device)?),
            seq,
            entry,
        )
    }

    pub fn all_own(&self) -> Result<Vec<serde_json::Value>> {
        read_entries(&self.layout.team_feed_dir(&self.team))
    }

    pub fn last_own(&self) -> Result<Option<serde_json::Value>> {
        Ok(self.all_own()?.pop())
    }

    pub fn all_peers(&self) -> Result<Vec<serde_json::Value>> {
        let dir = self.layout.team_dir(&self.team).join("peers");
        let listing = match std::fs::read_dir(&dir) {
            Ok(listing) => listing,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(StorageError::io(&dir, e)),
        };
        let mut entries = Vec::new();
        for child in listing {
            let child = child.map_err(|e| StorageError::io(&dir, e))?;
            if child
                .file_type()
                .map_err(|e| StorageError::io(child.path(), e))?
                .is_dir()
            {
                entries.extend(read_entries(&child.path())?);
            }
        }
        Ok(entries)
    }

    pub fn quarantine_count(&self) -> Result<usize> {
        let dir = self.layout.team_quarantine_dir(&self.team);
        match std::fs::read_dir(&dir) {
            Ok(mut entries) => entries.try_fold(0usize, |count, item| {
                let item = item.map_err(|e| StorageError::io(&dir, e))?;
                if item.file_name().to_string_lossy().ends_with(".reason.txt") {
                    Ok(count)
                } else {
                    Ok(count.saturating_add(1))
                }
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(StorageError::io(&dir, e)),
        }
    }

    pub fn quarantine(&self, name: &str, bytes: &[u8]) -> Result<()> {
        write_once(
            &self
                .layout
                .team_quarantine_dir(&self.team)
                .join(component(name)?),
            bytes,
        )
    }

    pub fn outbox_files(&self) -> Result<Vec<PathBuf>> {
        let dir = self.layout.team_outbox_dir(&self.team);
        let listing = match std::fs::read_dir(&dir) {
            Ok(listing) => listing,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(StorageError::io(&dir, e)),
        };
        let mut files = Vec::new();
        for item in listing {
            let item = item.map_err(|e| StorageError::io(&dir, e))?;
            if item
                .file_type()
                .map_err(|e| StorageError::io(item.path(), e))?
                .is_file()
            {
                files.push(item.path());
            }
        }
        files.sort();
        Ok(files)
    }

    pub fn save_outbox(&self, name: &str, ciphertext: &[u8]) -> Result<()> {
        write_once(
            &self
                .layout
                .team_outbox_dir(&self.team)
                .join(component(name)?),
            ciphertext,
        )
    }

    fn save_json(dir: &Path, seq: u64, entry: &serde_json::Value) -> Result<()> {
        write_once(
            &dir.join(format!("{seq:020}.json")),
            &serde_json::to_vec(entry)?,
        )
    }
}

fn write_once(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().ok_or_else(|| {
        StorageError::io(
            path,
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing parent"),
        )
    })?;
    std::fs::create_dir_all(dir).map_err(|e| StorageError::io(dir, e))?;
    match std::fs::symlink_metadata(path) {
        Ok(_) => {
            return Err(StorageError::io(
                path,
                std::io::Error::new(std::io::ErrorKind::AlreadyExists, "file already exists"),
            ))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(StorageError::io(path, error)),
    }
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| StorageError::io(dir, e))?;
    file.write_all(bytes)
        .map_err(|e| StorageError::io(path, e))?;
    file.as_file()
        .sync_all()
        .map_err(|e| StorageError::io(path, e))?;
    file.persist_noclobber(path)
        .map_err(|e| StorageError::io(path, e.error))?;
    Ok(())
}

fn read_entries(dir: &Path) -> Result<Vec<serde_json::Value>> {
    let listing = match std::fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(StorageError::io(dir, e)),
    };
    let mut paths = listing
        .map(|item| item.map(|e| e.path()).map_err(|e| StorageError::io(dir, e)))
        .collect::<Result<Vec<_>>>()?;
    paths.sort();
    paths
        .into_iter()
        .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
        .map(|p| {
            let bytes = std::fs::read(&p).map_err(|e| StorageError::io(&p, e))?;
            Ok(serde_json::from_slice(&bytes)?)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approved_append_only_log_refuses_replacement_and_recovers_head() {
        let dir = tempfile::tempdir().unwrap();
        let store = TeamStore::new(StorageLayout::new(dir.path()), "0123456789abcdef").unwrap();
        let first = serde_json::json!({"seq": 0, "kind": "member"});
        let next = serde_json::json!({"seq": 1, "kind": "bulletin"});
        store.save_own(0, &first).unwrap();
        store.save_own(1, &next).unwrap();
        assert!(store.save_own(0, &next).is_err());
        assert_eq!(store.all_own().unwrap(), vec![first, next.clone()]);
        assert_eq!(store.last_own().unwrap(), Some(next));
        assert!(TeamStore::new(StorageLayout::new(dir.path()), "../outside").is_err());
        assert!(store
            .save_peer("../outside", 0, &serde_json::json!({}))
            .is_err());
    }
}
