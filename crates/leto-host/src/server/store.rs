//! What a host keeps from one launch to the next: who it is, and the
//! devices it is paired with.
//!
//! Three files in one folder. `host-key.pem` is the host's private key,
//! which only the person who shares the PC may read. `host-cert.pem` is the
//! certificate that goes with it, the one every paired device remembers:
//! lose it and every device has to pair again. `host.json` holds the id the
//! host gives itself, and the paired devices: the certificate of each, the
//! name it goes by, and what it may do.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::rights::EVERY_RIGHT;

const KEY: &str = "host-key.pem";
const CERTIFICATE: &str = "host-cert.pem";
const STATE: &str = "host.json";

/// What `host.json` holds.
#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    /// The id the host reports. Clients tell hosts apart by it.
    #[serde(default)]
    id: String,
    /// The paired devices.
    #[serde(default)]
    devices: Vec<Written>,
    /// See [`super::Host::require_encryption`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    requires_encryption: bool,
}

/// A paired device, as `host.json` holds it.
#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum Written {
    /// As it was written before devices had names: the certificate alone,
    /// as PEM. Still read, so that no device has to pair again.
    Certificate(String),
    Named {
        /// As PEM.
        certificate: String,
        #[serde(default)]
        name: String,
        /// The bits of [`crate::rights`] it has. Not written for a device
        /// that may do everything: it then may do what a later version of
        /// Leto adds too, and so may one that an earlier version wrote.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rights: Option<u32>,
    },
}

/// A device the host is paired with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Paired {
    /// Its certificate, DER encoded: what it shows to be let in.
    pub certificate: Vec<u8>,
    /// The name it goes by on the host, when it has one.
    pub name: String,
    /// What it may do on the PC: bits of [`EVERY_RIGHT`].
    pub rights: u32,
}

/// The folder a host keeps its files in.
#[derive(Debug, Clone)]
pub(crate) struct Store {
    folder: PathBuf,
}

/// What a host that ran before left behind.
pub(crate) struct Kept {
    pub certificate: pem::Pem,
    pub key: pem::Pem,
    pub id: String,
    pub devices: Vec<Paired>,
    pub requires_encryption: bool,
}

impl Store {
    pub fn new(folder: &Path) -> Self {
        Self { folder: folder.to_owned() }
    }

    /// What was kept, or `None` for a host that starts for the first time.
    /// Files that are there and cannot be read are an error: starting over
    /// would silently unpair every device.
    pub fn load(&self) -> io::Result<Option<Kept>> {
        let key = match fs::read_to_string(self.folder.join(KEY)) {
            Ok(key) => key,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let certificate = fs::read_to_string(self.folder.join(CERTIFICATE))?;
        let state = match fs::read(self.folder.join(STATE)) {
            Ok(state) => serde_json::from_slice(&state).map_err(io::Error::other)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => State::default(),
            Err(error) => return Err(error),
        };
        let State { id, devices, requires_encryption } = state;
        // Never the text of a file in an error: one of them is a key.
        let unreadable = |name: &str| io::Error::other(format!("{name} is not a PEM file"));
        Ok(Some(Kept {
            certificate: pem::parse(certificate).map_err(|_| unreadable(CERTIFICATE))?,
            key: pem::parse(key).map_err(|_| unreadable(KEY))?,
            id,
            requires_encryption,
            devices: devices
                .into_iter()
                .filter_map(|device| {
                    let (certificate, name, rights) = match device {
                        Written::Certificate(certificate) => (certificate, String::new(), None),
                        Written::Named { certificate, name, rights } => (certificate, name, rights),
                    };
                    let certificate = pem::parse(certificate).ok()?.into_contents();
                    let rights = rights.unwrap_or(EVERY_RIGHT) & EVERY_RIGHT;
                    Some(Paired { certificate, name, rights })
                })
                .collect(),
        }))
    }

    /// Keeps who the host is. Done once, when it first starts.
    pub fn keep_identity(&self, certificate: &pem::Pem, key: &pem::Pem) -> io::Result<()> {
        fs::create_dir_all(&self.folder)?;
        write_private(&self.folder.join(KEY), pem::encode(key).as_bytes())?;
        fs::write(self.folder.join(CERTIFICATE), pem::encode(certificate))
    }

    /// Keeps the id, the paired devices and what is required of their
    /// streams, whenever they change.
    pub fn keep_devices(
        &self,
        id: &str,
        devices: &[Paired],
        requires_encryption: bool,
    ) -> io::Result<()> {
        let state = State {
            id: id.to_owned(),
            devices: devices
                .iter()
                .map(|device| Written::Named {
                    certificate: pem::encode(&pem::Pem::new(
                        "CERTIFICATE",
                        device.certificate.clone(),
                    )),
                    name: device.name.clone(),
                    rights: (device.rights != EVERY_RIGHT).then_some(device.rights),
                })
                .collect(),
            requires_encryption,
        };
        let text = serde_json::to_vec_pretty(&state).map_err(io::Error::other)?;
        fs::create_dir_all(&self.folder)?;
        // Whole or not at all: a file cut short would unpair every device.
        let draft = self.folder.join(format!("{STATE}.new"));
        fs::write(&draft, text)?;
        fs::rename(draft, self.folder.join(STATE))
    }
}

/// Copies what a host keeps in `from` to `to`, for another host to take it
/// up there: the same PC to every device. Returns whether `from` held any.
/// Each file is written anew, and takes what the folder `to` allows.
pub(crate) fn copy(from: &Path, to: &Path) -> io::Result<bool> {
    let key = match fs::read(from.join(KEY)) {
        Ok(key) => key,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let certificate = fs::read(from.join(CERTIFICATE))?;
    let state = match fs::read(from.join(STATE)) {
        Ok(state) => Some(state),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    fs::create_dir_all(to)?;
    write_private(&to.join(KEY), &key)?;
    fs::write(to.join(CERTIFICATE), certificate)?;
    match state {
        Some(state) => fs::write(to.join(STATE), state)?,
        // What is there would not go with the key.
        None => match fs::remove_file(to.join(STATE)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        },
    }
    Ok(true)
}

/// Writes a file that only its owner may read, where the system has such a
/// thing. On Windows it is as private as the folder it is in.
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;

    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    // A file that was there keeps what it allowed, unless told.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("leto-host-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        folder
    }

    #[test]
    fn a_host_finds_again_who_it_is_and_its_devices() {
        let folder = folder("again");
        let store = Store::new(&folder);
        assert!(store.load().expect("an empty folder reads").is_none());

        let certificate = pem::Pem::new("CERTIFICATE", vec![1, 2, 3]);
        let key = pem::Pem::new("PRIVATE KEY", vec![4, 5, 6]);
        store.keep_identity(&certificate, &key).expect("the identity is kept");
        // Without devices yet, the identity alone is enough.
        let kept = store.load().expect("the folder reads").expect("a host was here");
        assert_eq!((kept.certificate, kept.key), (certificate, key));
        assert!(kept.id.is_empty() && kept.devices.is_empty());

        let devices = [
            Paired { certificate: vec![7, 8], name: "Salon".to_owned(), rights: EVERY_RIGHT },
            // What its owner lets it do: watch, and nothing else.
            Paired { certificate: vec![9], name: String::new(), rights: 3 << 24 },
        ];
        store.keep_devices("an id", &devices, true).expect("the devices are kept");
        let kept = store.load().expect("the folder reads").expect("a host was here");
        assert_eq!(kept.id, "an id");
        assert!(kept.requires_encryption);
        assert_eq!(kept.devices, devices);
        let _ = fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_host_copied_elsewhere_is_the_same_host_there() {
        let (from, to) = (folder("copied-from"), folder("copied-to"));
        assert!(!copy(&from, &to).expect("nothing to copy is no error"));
        assert!(!to.exists());

        let store = Store::new(&from);
        let certificate = pem::Pem::new("CERTIFICATE", vec![1, 2, 3]);
        let key = pem::Pem::new("PRIVATE KEY", vec![4, 5, 6]);
        store.keep_identity(&certificate, &key).expect("the identity is kept");
        let devices =
            [Paired { certificate: vec![7, 8], name: "Salon".to_owned(), rights: EVERY_RIGHT }];
        store.keep_devices("an id", &devices, true).expect("the devices are kept");
        // What another host left there goes.
        fs::create_dir_all(&to).expect("made");
        fs::write(to.join(KEY), "another key").expect("written");

        assert!(copy(&from, &to).expect("copied"));
        let kept = Store::new(&to).load().expect("the folder reads").expect("a host is there");
        assert_eq!((kept.certificate, kept.key, kept.id), (certificate, key, "an id".to_owned()));
        assert_eq!(kept.devices, devices);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(to.join(KEY)).expect("the key").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = fs::remove_dir_all(&from);
        let _ = fs::remove_dir_all(&to);
    }

    /// Armand's PC paired its first device on 2026-11-30, before devices
    /// had names: that device stays paired.
    #[test]
    fn devices_kept_before_they_had_names_are_still_paired() {
        let folder = folder("unnamed");
        let store = Store::new(&folder);
        let certificate = pem::Pem::new("CERTIFICATE", vec![1, 2, 3]);
        store.keep_identity(&certificate, &pem::Pem::new("PRIVATE KEY", vec![4])).expect("kept");
        let device = pem::encode(&pem::Pem::new("CERTIFICATE", vec![7, 8]));
        let older = serde_json::json!({ "id": "an id", "devices": [device] });
        fs::write(folder.join(STATE), older.to_string()).expect("written");

        let kept = store.load().expect("the folder reads").expect("a host was here");
        let same = Paired { certificate: vec![7, 8], name: String::new(), rights: EVERY_RIGHT };
        assert_eq!(kept.devices, [same]);
        assert!(!kept.requires_encryption, "off until its owner turns it on");

        // Nor before each had its rights: it keeps doing what it did.
        let named = serde_json::json!({ "certificate": device, "name": "Salon" });
        let older = serde_json::json!({ "id": "an id", "devices": [named] });
        fs::write(folder.join(STATE), older.to_string()).expect("written");
        let kept = store.load().expect("the folder reads").expect("a host was here");
        assert_eq!((kept.devices[0].name.as_str(), kept.devices[0].rights), ("Salon", EVERY_RIGHT));
        let _ = fs::remove_dir_all(&folder);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_reads_the_key() {
        use std::os::unix::fs::PermissionsExt as _;

        let folder = folder("private");
        let store = Store::new(&folder);
        let certificate = pem::Pem::new("CERTIFICATE", vec![1]);
        store.keep_identity(&certificate, &pem::Pem::new("PRIVATE KEY", vec![2])).expect("kept");
        let mode = fs::metadata(folder.join(KEY)).expect("the key is there").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_damaged_key_is_an_error_that_does_not_quote_it() {
        let folder = folder("damaged");
        fs::create_dir_all(&folder).expect("a folder");
        fs::write(folder.join(KEY), "secret words that are no key").expect("written");
        fs::write(folder.join(CERTIFICATE), "neither is this").expect("written");
        let error = Store::new(&folder).load().err().expect("nothing to start from");
        assert!(!error.to_string().contains("secret"), "{error}");
        let _ = fs::remove_dir_all(&folder);
    }
}
