//! Device-key custody (design §5.3, decision OQ2): OS keychain by default.
//! `GURGEH_KEYSTORE=file:<dir>` selects a 0600 file store — for tests and
//! headless agent hosts that have no keychain.

use std::path::PathBuf;

#[cfg(target_os = "macos")]
use apple_native_keyring_store::keychain::Store as PlatformStore;
#[cfg(all(unix, not(target_os = "macos")))]
use dbus_secret_service_keyring_store::Store as PlatformStore;
use gurgeh_feed::keys::{DeviceKeys, ExportedSecrets};
use keyring_core::{api::CredentialStoreApi, Entry};
#[cfg(windows)]
use windows_native_keyring_store::Store as PlatformStore;

const SERVICE: &str = "gurgeh-team";

fn keychain_entry(team_id: &str) -> keyring_core::Result<Entry> {
    PlatformStore::new()?.build(SERVICE, team_id, None)
}

pub trait KeyStore {
    fn load(&self, team_id: &str) -> Result<Option<DeviceKeys>, Box<dyn std::error::Error>>;
    fn save(&self, team_id: &str, keys: &DeviceKeys) -> Result<(), Box<dyn std::error::Error>>;
}

#[derive(Debug)]
pub enum KeyStoreKind {
    Keychain,
    File(PathBuf),
}

pub fn keystore_from_spec(spec: Option<&str>) -> KeyStoreKind {
    match spec.and_then(|s| s.strip_prefix("file:")) {
        Some(dir) => KeyStoreKind::File(PathBuf::from(dir)),
        None => KeyStoreKind::Keychain,
    }
}

pub fn open_keystore() -> Box<dyn KeyStore> {
    match keystore_from_spec(std::env::var("GURGEH_KEYSTORE").ok().as_deref()) {
        KeyStoreKind::File(dir) => Box::new(FileKeyStore::new(dir)),
        KeyStoreKind::Keychain => Box::new(KeychainKeyStore),
    }
}

#[derive(Debug)]
pub struct KeychainKeyStore;

impl KeyStore for KeychainKeyStore {
    fn load(&self, team_id: &str) -> Result<Option<DeviceKeys>, Box<dyn std::error::Error>> {
        let entry = keychain_entry(team_id)?;
        match entry.get_password() {
            Ok(json) => Ok(Some(DeviceKeys::import_secrets(&serde_json::from_str::<
                ExportedSecrets,
            >(&json)?)?)),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn save(&self, team_id: &str, keys: &DeviceKeys) -> Result<(), Box<dyn std::error::Error>> {
        let entry = keychain_entry(team_id)?;
        match entry.get_password() {
            Ok(_) => return Err("device keys already exist for this team".into()),
            Err(keyring_core::Error::NoEntry) => {}
            Err(error) => return Err(error.into()),
        }
        let json = serde_json::to_string(&keys.export_secrets())?;
        entry.set_password(&json)?;
        Ok(())
    }
}

#[derive(Debug)]
pub struct FileKeyStore {
    dir: PathBuf,
}

impl FileKeyStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn path_for(&self, team_id: &str) -> PathBuf {
        self.dir.join(format!(
            "{}.key.json",
            gurgeh_feed::canonical::sha256_prefixed(team_id.as_bytes()).replace(':', "-")
        ))
    }
}

impl KeyStore for FileKeyStore {
    fn load(&self, team_id: &str) -> Result<Option<DeviceKeys>, Box<dyn std::error::Error>> {
        match std::fs::read_to_string(self.path_for(team_id)) {
            Ok(json) => Ok(Some(DeviceKeys::import_secrets(&serde_json::from_str(
                &json,
            )?)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn save(&self, team_id: &str, keys: &DeviceKeys) -> Result<(), Box<dyn std::error::Error>> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.path_for(team_id);
        let json = serde_json::to_string(&keys.export_secrets())?;
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            f.write_all(json.as_bytes())?;
        }
        #[cfg(not(unix))]
        return Err("File keystore is only available on Unix".into());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_keystore_round_trip_and_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let ks = FileKeyStore::new(dir.path().to_path_buf());
        assert!(ks.load("sha256:t").unwrap().is_none());
        let k = gurgeh_feed::keys::DeviceKeys::generate().unwrap();
        ks.save("sha256:t", &k).unwrap();
        assert!(ks
            .save(
                "sha256:t",
                &gurgeh_feed::keys::DeviceKeys::generate().unwrap()
            )
            .is_err());
        assert_eq!(ks.load("sha256:t").unwrap().unwrap().public(), k.public());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(ks.path_for("sha256:t"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn env_selects_file_store() {
        let dir = tempfile::tempdir().unwrap();
        let spec = format!("file:{}", dir.path().display());
        assert!(matches!(
            keystore_from_spec(Some(&spec)),
            KeyStoreKind::File(_)
        ));
        assert!(matches!(keystore_from_spec(None), KeyStoreKind::Keychain));
    }
}
