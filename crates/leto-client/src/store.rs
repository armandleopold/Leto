//! What the client remembers between runs: its own identity and its hosts.
//!
//! Everything lives in one JSON file. The private key in it is what the hosts
//! trust, so the file is created readable by its owner only where the system
//! allows that to be said, and the key in it is locked for that person where
//! the system does so ([`leto_system::safe`]).

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use leto_core::model::{HostId, HostKind};
use leto_system::safe::{self, Safe};
use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "client.json";

/// The certificate and private key this device presents to hosts, as PEM.
#[derive(Clone)]
pub struct Identity {
    pub certificate: String,
    pub private_key: String,
}

/// An identity as the file holds it: with its private key locked where the
/// system locks it, as text elsewhere and in a file from before Leto did.
#[derive(Serialize, Deserialize)]
struct WrittenIdentity {
    certificate: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    private_key: Option<String>,
    /// See [`Safe::lock`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    locked_private_key: Option<String>,
}

/// A host the client keeps: one it paired with or one added by hand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedHost {
    pub id: HostId,
    pub name: String,
    /// Where the host answered last.
    pub address: String,
    pub port: u16,
    /// Other ways the host was reached: on another network, through a VPN,
    /// or at the address it gives itself on its own network.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_addresses: Vec<SavedAddress>,
    pub kind: HostKind,
    /// The host's certificate from pairing, as PEM. `None` until paired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate: Option<String>,
    /// The address of the host's network card, as in `00:11:22:33:44:55`,
    /// to wake it with. `None` until the host has told it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
}

/// One more address of a saved host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedAddress {
    pub address: String,
    pub port: u16,
}

/// What the file says.
#[derive(Default, Clone)]
pub struct Saved {
    pub identity: Option<Identity>,
    pub hosts: Vec<SavedHost>,
}

/// The content of the file.
#[derive(Default, Serialize, Deserialize)]
struct Written {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<WrittenIdentity>,
    #[serde(default)]
    hosts: Vec<SavedHost>,
}

/// Reads and writes the file.
#[derive(Debug, Clone)]
pub struct Store {
    path: PathBuf,
    safe: Option<Safe>,
}

impl Store {
    /// A store in `directory`. Nothing is read or created yet.
    pub fn in_directory(directory: &Path) -> Self {
        Self { path: directory.join(FILE_NAME), safe: Safe::of_this_system() }
    }

    /// The file this store reads and writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Loads the file. A missing file is an empty store. A key that is there
    /// and cannot be opened is an error: a new one would have to be paired
    /// with every PC again. A file whose key is not locked, where the system
    /// locks it, is written again with it locked.
    pub fn load(&self) -> io::Result<Saved> {
        let written: Written = match fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(invalid)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Saved::default()),
            Err(error) => return Err(error),
        };
        let mut in_clear = false;
        let identity = match written.identity {
            None => None,
            Some(WrittenIdentity { certificate, private_key, locked_private_key }) => {
                let private_key = match (locked_private_key, private_key) {
                    (Some(locked), _) => self.unlock(&locked)?,
                    (None, Some(key)) => {
                        in_clear = true;
                        key
                    }
                    (None, None) => {
                        return Err(invalid("the identity of this device has no private key"));
                    }
                };
                Some(Identity { certificate, private_key })
            }
        };
        let saved = Saved { identity, hosts: written.hosts };
        if in_clear && self.safe.is_some() {
            // The old file stays as it was until the new one is whole, and
            // is still good when this fails.
            match self.save(&saved) {
                Ok(()) => {
                    log::info!("the private key in {} is now locked", self.path.display());
                }
                Err(error) => log::warn!(
                    "the private key in {} could not be locked: {error}",
                    self.path.display()
                ),
            }
        }
        Ok(saved)
    }

    /// Writes the file, replacing it in one step so a crash cannot leave half
    /// of it behind.
    pub fn save(&self, saved: &Saved) -> io::Result<()> {
        let identity = match &saved.identity {
            None => None,
            Some(Identity { certificate, private_key }) => {
                let locked = self.safe.map(|safe| safe.lock(private_key.as_bytes())).transpose()?;
                Some(WrittenIdentity {
                    certificate: certificate.clone(),
                    private_key: locked.is_none().then(|| private_key.clone()),
                    locked_private_key: locked,
                })
            }
        };
        let written = Written { identity, hosts: saved.hosts.clone() };
        replace_private(&self.path, &serde_json::to_vec_pretty(&written).map_err(invalid)?)
    }

    fn unlock(&self, locked: &str) -> io::Result<String> {
        let safe = self.safe.ok_or_else(|| closed(&self.path))?;
        safe.unlock(locked).ok_or_else(|| closed(&self.path))
    }
}

fn closed(path: &Path) -> io::Error {
    safe::closed(path, "pair this device again")
}

fn invalid(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

/// Writes a private file in the place of another in one step, as
/// [`write_private`] does a new one.
///
/// # Errors
///
/// When it cannot be written: the old one stays.
pub fn replace_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    write_private(Path::new(&temporary), bytes)?;
    fs::rename(&temporary, path)
}

/// Writes a file only its owner can read, on systems with Unix permissions.
/// On Windows the file inherits the profile folder's protection.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;

    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary_directory(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("leto-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        directory
    }

    #[test]
    fn a_missing_file_is_an_empty_store() {
        let store = Store::in_directory(&temporary_directory("missing"));
        let saved = store.load().expect("a missing file loads");
        assert!(saved.identity.is_none());
        assert!(saved.hosts.is_empty());
    }

    #[test]
    fn what_is_saved_comes_back() {
        let directory = temporary_directory("roundtrip");
        let store = Store::in_directory(&directory);
        let host = SavedHost {
            id: HostId("abc".into()),
            name: "Salon".into(),
            address: "192.168.1.20".into(),
            port: 47989,
            other_addresses: vec![SavedAddress { address: "10.8.0.3".into(), port: 47989 }],
            kind: HostKind::Apollo,
            certificate: Some("PEM".into()),
            card: Some("00:11:22:33:44:55".into()),
        };
        let saved = Saved {
            identity: Some(Identity { certificate: "C".into(), private_key: "K".into() }),
            hosts: vec![host.clone()],
        };
        store.save(&saved).expect("the store saves");

        let loaded = store.load().expect("the store loads");
        assert_eq!(loaded.hosts, vec![host]);
        assert_eq!(loaded.identity.map(|identity| identity.private_key), Some("K".into()));
        let _ = fs::remove_dir_all(&directory);
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private() {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = temporary_directory("private");
        let store = Store::in_directory(&directory);
        store.save(&Saved::default()).expect("the store saves");
        let mode = fs::metadata(store.path()).expect("the file exists").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_file_from_before_other_addresses_still_loads() {
        let directory = temporary_directory("older");
        fs::create_dir_all(&directory).expect("the directory is created");
        let store = Store::in_directory(&directory);
        let older = br#"{"hosts":[{"id":"abc","name":"Salon","address":"10.8.0.3","port":47989,"kind":"apollo"}]}"#;
        fs::write(store.path(), older).expect("the file is written");
        let loaded = store.load().expect("the store loads");
        assert_eq!(loaded.hosts[0].address, "10.8.0.3");
        assert!(loaded.hosts[0].other_addresses.is_empty());
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_damaged_file_is_an_error_not_a_silent_reset() {
        let directory = temporary_directory("damaged");
        fs::create_dir_all(&directory).expect("the directory is created");
        let store = Store::in_directory(&directory);
        fs::write(store.path(), b"{ not json").expect("the file is written");
        assert!(store.load().is_err());
        let _ = fs::remove_dir_all(&directory);
    }

    fn paired() -> Saved {
        Saved {
            identity: Some(Identity { certificate: "C".into(), private_key: "KEY-TEXT".into() }),
            hosts: vec![SavedHost {
                id: HostId("abc".into()),
                name: "Salon".into(),
                address: "192.168.1.20".into(),
                port: 47989,
                other_addresses: Vec::new(),
                kind: HostKind::Apollo,
                certificate: Some("PEM".into()),
                card: None,
            }],
        }
    }

    fn with(directory: &Path, safe: Option<Safe>) -> Store {
        Store { path: directory.join(FILE_NAME), safe }
    }

    fn text(store: &Store) -> String {
        fs::read_to_string(store.path()).expect("the file is there")
    }

    #[test]
    fn a_file_in_clear_is_locked_and_keeps_its_pairings() {
        let directory = temporary_directory("locked");
        with(&directory, None).save(&paired()).expect("an older Leto saves");
        let store = with(&directory, Some(Safe::for_tests()));
        assert!(text(&store).contains("KEY-TEXT"));

        for _ in 0..2 {
            let loaded = store.load().expect("the store loads");
            assert_eq!(loaded.hosts, paired().hosts);
            assert_eq!(loaded.identity.map(|kept| kept.private_key), Some("KEY-TEXT".into()));
            assert!(!text(&store).contains("KEY-TEXT"));
        }
        assert!(!directory.join("client.json.tmp").exists());
        let _ = fs::remove_dir_all(&directory);
    }

    /// Stopped while it wrote the new file: the old one is still whole, and
    /// the next start goes on from it.
    #[test]
    fn a_change_stopped_midway_loses_nothing() {
        let directory = temporary_directory("midway");
        with(&directory, None).save(&paired()).expect("an older Leto saves");
        fs::write(directory.join("client.json.tmp"), b"{ \"identity\": { \"cer").expect("half");
        let store = with(&directory, Some(Safe::for_tests()));
        let loaded = store.load().expect("the store loads");
        assert_eq!(loaded.hosts, paired().hosts);
        assert!(!text(&store).contains("KEY-TEXT"));
        assert!(store.load().expect("and again").identity.is_some());
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_key_the_system_does_not_lock_stays_as_it_was() {
        let directory = temporary_directory("no-lock");
        with(&directory, None).save(&paired()).expect("an older Leto saves");
        let before = text(&with(&directory, None));
        for safe in [Safe::that_never_locks(), Safe::that_never_opens()] {
            let store = with(&directory, Some(safe));
            let loaded = store.load().expect("the old file is still good");
            assert_eq!(loaded.hosts, paired().hosts);
            assert_eq!(text(&store), before);
            assert!(store.save(&paired()).is_err(), "a key is not written in clear instead");
            assert_eq!(text(&store), before);
        }
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_key_that_does_not_open_is_an_error_and_the_file_stays() {
        let directory = temporary_directory("closed");
        with(&directory, Some(Safe::for_tests())).save(&paired()).expect("the store saves");
        let before = text(&with(&directory, None));
        for safe in [None, Some(Safe::that_never_opens())] {
            let store = with(&directory, safe);
            let error = store.load().err().expect("the key does not open").to_string();
            assert!(error.contains("client.json") && error.contains("account"), "{error}");
            assert_eq!(text(&store), before);
        }
        let _ = fs::remove_dir_all(&directory);
    }

    /// As this system does it, whichever it is.
    #[test]
    fn the_key_is_in_clear_only_where_the_system_locks_nothing() {
        let directory = temporary_directory("here");
        let store = Store::in_directory(&directory);
        store.save(&paired()).expect("the store saves");
        assert_eq!(text(&store).contains("KEY-TEXT"), !leto_system::secret::LOCKS);
        let loaded = store.load().expect("the store loads");
        assert_eq!(loaded.identity.map(|kept| kept.private_key), Some("KEY-TEXT".into()));
        let _ = fs::remove_dir_all(&directory);
    }
}
