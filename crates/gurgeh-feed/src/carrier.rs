//! Immutable encrypted files in a folder, independent of how it is copied.

use std::io::Write;
use std::path::{Component, Path, PathBuf};

use crate::{FeedError, Result};

#[derive(Debug, Clone)]
pub struct Carrier {
    root: PathBuf,
}

fn component(name: &str) -> Result<&str> {
    let mut parts = Path::new(name).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(_)), None) => Ok(name),
        _ => Err(FeedError::Membership(
            "invalid carrier path component".into(),
        )),
    }
}

impl Carrier {
    /// # Errors
    /// Refuses a team id that is not a complete SHA-256 digest.
    pub fn new(root: &Path, team_id: &str) -> Result<Self> {
        let digest = team_id
            .strip_prefix("sha256:")
            .ok_or_else(|| FeedError::Membership("invalid team id".into()))?;
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(FeedError::Membership("invalid team id".into()));
        }
        Ok(Self {
            root: root.join(digest),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// A sibling folder that holds only join requests. A device that is not
    /// yet a member can be given this folder alone, so it never receives the
    /// team's feeds.
    pub fn join_root(&self) -> PathBuf {
        let name = self
            .root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.root.with_file_name(format!("{name}-join"))
    }

    /// # Errors
    /// Invalid identifiers or a failed write, including an existing file.
    pub fn write_entry(
        &self,
        device: &str,
        seq: u64,
        hash: &str,
        ciphertext: &[u8],
    ) -> Result<PathBuf> {
        let device = component(device)?;
        let digest = hash
            .strip_prefix("sha256:")
            .ok_or_else(|| FeedError::Membership("invalid entry hash".into()))?;
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(FeedError::Membership("invalid entry hash".into()));
        }
        let name = format!(
            "{seq:012}-{}.age",
            digest
                .get(..8)
                .ok_or_else(|| FeedError::Membership("invalid entry hash".into()))?
        );
        write_once(
            &self.root.join("feeds").join(device.replace(':', "-")),
            &name,
            ciphertext,
        )
    }

    /// # Errors
    /// Invalid file name or failed write.
    pub fn write_join_request(&self, name: &str, ciphertext: &[u8]) -> Result<PathBuf> {
        write_once(
            &self.join_root().join("requests"),
            component(name)?,
            ciphertext,
        )
    }

    /// # Errors
    /// Invalid file name or failed write.
    pub fn write_bundle(&self, name: &str, ciphertext: &[u8]) -> Result<PathBuf> {
        write_once(&self.root.join("bundles"), component(name)?, ciphertext)
    }
}

fn write_once(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).map_err(|e| FeedError::io(dir, e))?;
    let path = dir.join(name);
    match std::fs::metadata(&path) {
        Ok(metadata) if metadata.len() != u64::try_from(bytes.len()).unwrap_or(u64::MAX) => {
            return Err(FeedError::AlreadyExists(path));
        }
        Ok(_) => {
            if std::fs::read(&path).map_err(|error| FeedError::io(&path, error))? == bytes {
                return Ok(path);
            }
            return Err(FeedError::AlreadyExists(path));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(FeedError::io(&path, error)),
    }
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| FeedError::io(dir, e))?;
    file.write_all(bytes).map_err(|e| FeedError::io(&path, e))?;
    file.as_file()
        .sync_all()
        .map_err(|e| FeedError::io(&path, e))?;
    file.persist_noclobber(&path).map_err(|e| {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            FeedError::AlreadyExists(path.clone())
        } else {
            FeedError::io(&path, e.error)
        }
    })?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_requests_live_beside_the_team_folder_never_inside_it() {
        let dir = tempfile::tempdir().unwrap();
        let id = format!("sha256:{}", "ab".repeat(32));
        let carrier = Carrier::new(dir.path(), &id).unwrap();
        let written = carrier.write_join_request("join-x.age", b"sealed").unwrap();
        assert_eq!(
            carrier.join_root(),
            dir.path().join(format!("{}-join", "ab".repeat(32)))
        );
        assert_eq!(
            written,
            carrier.join_root().join("requests").join("join-x.age")
        );
        assert!(!carrier.join_root().starts_with(carrier.root()));
        assert!(
            !carrier.root().exists(),
            "nothing is written into the team folder"
        );
    }

    #[test]
    fn approved_carrier_never_replaces_a_published_entry() {
        let dir = tempfile::tempdir().unwrap();
        let id = format!("sha256:{}", "ab".repeat(32));
        let carrier = Carrier::new(dir.path(), &id).unwrap();
        let path = carrier
            .write_entry("ed25519:device", 0, &id, b"sealed original")
            .unwrap();
        assert!(carrier
            .write_entry("ed25519:device", 0, &id, b"replacement")
            .is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"sealed original");
        assert!(carrier.write_bundle("../outside", b"sealed").is_err());
    }
}
