//! What a host keeps from one launch to the next: who it is, and the
//! devices it is paired with.
//!
//! Three files in one folder. `host-key.pem` is the host's private key,
//! which only the person who shares the PC may read. `host-cert.pem` is the
//! certificate that goes with it, the one every paired device remembers:
//! lose it and every device has to pair again. `host.json` holds the id the
//! host gives itself, and the paired devices: the certificate of each, the
//! name it goes by, and what it may do.
//!
//! Where the system locks secrets for a person ([`leto_system::safe`]), the
//! key is locked in the folder of a person, and the file says so on its
//! first line. It is not in the folder of Leto's service, which only the
//! system and administrators open: the host there runs as neither of the
//! accounts that hand it over and take it back. In between it is locked for
//! this PC, so that an administrator of another account can pass it on.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
};

use leto_system::safe::{self, Safe};
use serde::{Deserialize, Serialize};

use crate::rights::EVERY_RIGHT;

const KEY: &str = "host-key.pem";
const CERTIFICATE: &str = "host-cert.pem";
const STATE: &str = "host.json";

/// The first line of a key that is locked for a person: see [`Safe::lock`].
const LOCKED: &str = "# Locked by Leto for the Windows account that shares this PC.";

/// The first line of a key on its way between a person and Leto's service:
/// see [`Safe::lock_for_pc`].
const ON_ITS_WAY: &str = "# Locked by Leto for this PC.";

/// Held while a key is read and written again: the app does both from
/// several threads.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn one_at_a_time() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Who may open a key once it is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Opens {
    /// Whoever may open its folder.
    Folder,
    /// The person this program runs as.
    Person,
    /// Whoever may open its folder, on this PC only.
    Pc,
}

/// The file of a key, and how the system locks one.
struct Key {
    path: PathBuf,
    safe: Option<Safe>,
}

impl Key {
    fn of(folder: &Path, safe: Option<Safe>) -> Self {
        Self { path: folder.join(KEY), safe }
    }

    /// The key, as PEM, and whom it was written for.
    fn read(&self) -> io::Result<(String, Opens)> {
        let text = fs::read_to_string(&self.path)?;
        let (locked, opens) = if let Some(locked) = text.strip_prefix(LOCKED) {
            (locked, Opens::Person)
        } else if let Some(locked) = text.strip_prefix(ON_ITS_WAY) {
            (locked, Opens::Pc)
        } else {
            return Ok((text, Opens::Folder));
        };
        let key = self
            .safe
            .and_then(|safe| safe.unlock(locked))
            .ok_or_else(|| safe::closed(&self.path, "pair every device again"))?;
        Ok((key, opens))
    }

    /// Writes it whole or not at all: the one that was there stays until
    /// then. Where the system locks nothing, it is written as it is.
    fn write(&self, key: &str, opens: Opens) -> io::Result<()> {
        let written = match (self.safe, opens) {
            (None, _) | (_, Opens::Folder) => key.to_owned(),
            (Some(safe), Opens::Person) => format!("{LOCKED}\n{}\n", safe.lock(key.as_bytes())?),
            (Some(safe), Opens::Pc) => {
                format!("{ON_ITS_WAY}\n{}\n", safe.lock_for_pc(key.as_bytes())?)
            }
        };
        let draft = self.path.with_extension("pem.new");
        write_private(&draft, written.as_bytes())?;
        fs::rename(draft, &self.path)
    }

    /// Has the key open for `opens` alone from now on.
    fn turn_over(&self, opens: Opens) -> io::Result<()> {
        if self.safe.is_none() {
            return Ok(());
        }
        let (key, now) = match self.read() {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if now == opens { Ok(()) } else { self.write(&key, opens) }
    }
}

/// Has the key kept in `folder`, if there is one, open for `opens` alone.
/// Nothing changes where the system locks nothing.
pub(crate) fn turn_over(folder: &Path, opens: Opens) -> io::Result<()> {
    let _one = one_at_a_time();
    Key::of(folder, Safe::of_this_system()).turn_over(opens)
}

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
    /// See [`super::Host::end_idle_after`], in seconds. 0 for never.
    #[serde(default, skip_serializing_if = "is_zero")]
    ends_idle_after: u64,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "as serde calls it")]
const fn is_zero(seconds: &u64) -> bool {
    *seconds == 0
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
    /// Whom the key is written for.
    opens: Opens,
    safe: Option<Safe>,
}

/// What a host that ran before left behind.
pub(crate) struct Kept {
    pub certificate: pem::Pem,
    pub key: pem::Pem,
    pub id: String,
    pub devices: Vec<Paired>,
    pub requires_encryption: bool,
    /// In seconds, 0 for never.
    pub ends_idle_after: u64,
}

impl Store {
    pub fn new(folder: &Path, opens: Opens) -> Self {
        Self { folder: folder.to_owned(), opens, safe: Safe::of_this_system() }
    }

    /// What was kept, or `None` for a host that starts for the first time.
    /// Files that are there and cannot be read are an error: starting over
    /// would silently unpair every device. A key that is not locked as it
    /// should be is written again, and still good when that fails.
    pub fn load(&self) -> io::Result<Option<Kept>> {
        let _one = one_at_a_time();
        let file = Key::of(&self.folder, self.safe);
        let (key, opens) = match file.read() {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if self.safe.is_some() && opens != self.opens {
            match file.write(&key, self.opens) {
                Ok(()) => log::info!("{} is now kept for: {:?}", file.path.display(), self.opens),
                Err(error) => {
                    log::warn!("{} could not be written again: {error}", file.path.display());
                }
            }
        }
        let certificate = fs::read_to_string(self.folder.join(CERTIFICATE))?;
        let state = match fs::read(self.folder.join(STATE)) {
            Ok(state) => serde_json::from_slice(&state).map_err(io::Error::other)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => State::default(),
            Err(error) => return Err(error),
        };
        let State { id, devices, requires_encryption, ends_idle_after } = state;
        // Never the text of a file in an error: one of them is a key.
        let unreadable = |name: &str| io::Error::other(format!("{name} is not a PEM file"));
        Ok(Some(Kept {
            certificate: pem::parse(certificate).map_err(|_| unreadable(CERTIFICATE))?,
            key: pem::parse(key).map_err(|_| unreadable(KEY))?,
            id,
            requires_encryption,
            ends_idle_after,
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
        let _one = one_at_a_time();
        fs::create_dir_all(&self.folder)?;
        Key::of(&self.folder, self.safe).write(&pem::encode(key), self.opens)?;
        fs::write(self.folder.join(CERTIFICATE), pem::encode(certificate))
    }

    /// Keeps the id, the paired devices and what is required of their
    /// streams, whenever they change. A device that does nothing is let go
    /// after `ends_idle_after` seconds, or never with 0.
    pub fn keep_devices(
        &self,
        id: &str,
        devices: &[Paired],
        requires_encryption: bool,
        ends_idle_after: u64,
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
            ends_idle_after,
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
/// Each file is written anew, and takes what the folder `to` allows. The
/// key is written there for `opens`, and never as a lock that does not open
/// here: that is an error, before anything is written.
pub(crate) fn copy(from: &Path, to: &Path, opens: Opens) -> io::Result<bool> {
    copy_with(from, to, opens, Safe::of_this_system())
}

fn copy_with(from: &Path, to: &Path, opens: Opens, safe: Option<Safe>) -> io::Result<bool> {
    let _one = one_at_a_time();
    let key = match Key::of(from, safe).read() {
        Ok((key, _)) => key,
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
    Key::of(to, safe).write(&key, opens)?;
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
        let store = Store::new(&folder, Opens::Person);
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
        store.keep_devices("an id", &devices, true, 7200).expect("the devices are kept");
        let kept = store.load().expect("the folder reads").expect("a host was here");
        assert_eq!(kept.id, "an id");
        assert!(kept.requires_encryption);
        assert_eq!(kept.ends_idle_after, 7200);
        assert_eq!(kept.devices, devices);
        let _ = fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_host_copied_elsewhere_is_the_same_host_there() {
        let (from, to) = (folder("copied-from"), folder("copied-to"));
        assert!(!copy(&from, &to, Opens::Folder).expect("nothing to copy is no error"));
        assert!(!to.exists());

        let store = Store::new(&from, Opens::Person);
        let certificate = pem::Pem::new("CERTIFICATE", vec![1, 2, 3]);
        let key = pem::Pem::new("PRIVATE KEY", vec![4, 5, 6]);
        store.keep_identity(&certificate, &key).expect("the identity is kept");
        let devices =
            [Paired { certificate: vec![7, 8], name: "Salon".to_owned(), rights: EVERY_RIGHT }];
        store.keep_devices("an id", &devices, true, 7200).expect("the devices are kept");
        // What another host left there goes.
        fs::create_dir_all(&to).expect("made");
        fs::write(to.join(KEY), "another key").expect("written");

        assert!(copy(&from, &to, Opens::Folder).expect("copied"));
        let kept = Store::new(&to, Opens::Folder)
            .load()
            .expect("the folder reads")
            .expect("a host is there");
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

    #[test]
    fn a_key_in_clear_is_locked_and_the_host_stays_the_same() {
        let folder = folder("locked");
        let with = |safe| Store { folder: folder.clone(), opens: Opens::Person, safe };
        let certificate = pem::Pem::new("CERTIFICATE", vec![1, 2, 3]);
        let key = pem::Pem::new("PRIVATE KEY", vec![4, 5, 6]);
        // As every Leto wrote it before.
        with(None).keep_identity(&certificate, &key).expect("the identity is kept");
        let on_disk = || fs::read_to_string(folder.join(KEY)).expect("the key is there");
        assert_eq!(on_disk(), pem::encode(&key));
        // What a stop in the middle leaves behind does no harm.
        fs::write(folder.join("host-key.pem.new"), "half a ke").expect("written");

        // A system that does not lock it leaves it as it was, still good.
        let kept = with(Some(Safe::that_never_locks())).load().expect("it reads").expect("a host");
        assert_eq!((kept.key, on_disk()), (key.clone(), pem::encode(&key)));

        for _ in 0..2 {
            let kept = with(Some(Safe::for_tests())).load().expect("it reads").expect("a host");
            assert_eq!((&kept.key, &kept.certificate), (&key, &certificate));
            assert!(on_disk().starts_with(LOCKED) && !on_disk().contains("PRIVATE KEY"));
        }

        // One that does not open is told, and no other takes its place.
        let locked = on_disk();
        for safe in [None, Some(Safe::that_never_opens())] {
            let error = with(safe).load().err().expect("nothing to start from");
            assert!(error.to_string().contains("does not open"), "{error}");
            assert_eq!(on_disk(), locked);
        }
        let _ = fs::remove_dir_all(&folder);
    }

    /// The way of the key to Leto's service and back: the person's app
    /// readies it, and an administrator, perhaps of another account, passes
    /// it on.
    #[test]
    fn a_locked_key_goes_to_the_service_and_comes_back() {
        let (app, service) = (folder("way-app"), folder("way-service"));
        let safe = Some(Safe::for_tests());
        let certificate = pem::Pem::new("CERTIFICATE", vec![1, 2, 3]);
        let key = pem::Pem::new("PRIVATE KEY", vec![4, 5, 6]);
        let store = Store { folder: app.clone(), opens: Opens::Person, safe };
        store.keep_identity(&certificate, &key).expect("the identity is kept");
        let on_disk =
            |folder: &Path| fs::read_to_string(folder.join(KEY)).expect("the key is there");
        assert!(on_disk(&app).starts_with(LOCKED));

        // One that does not open here is not passed on as it is.
        let closed = copy_with(&app, &service, Opens::Folder, Some(Safe::that_never_opens()));
        assert!(closed.is_err() && !service.exists());

        Key::of(&app, safe).turn_over(Opens::Pc).expect("readied");
        assert!(on_disk(&app).starts_with(ON_ITS_WAY) && !on_disk(&app).contains("PRIVATE KEY"));
        assert!(copy_with(&app, &service, Opens::Folder, safe).expect("copied"));
        // The service opens it with no one's account.
        assert_eq!(on_disk(&service), pem::encode(&key));

        // What stays with the person is locked for them again.
        Key::of(&app, safe).turn_over(Opens::Person).expect("locked");
        assert!(on_disk(&app).starts_with(LOCKED));

        assert!(copy_with(&service, &app, Opens::Pc, safe).expect("copied"));
        assert!(on_disk(&app).starts_with(ON_ITS_WAY));
        let kept = store.load().expect("it reads").expect("a host");
        assert_eq!((kept.key, kept.certificate), (key, certificate));
        assert!(on_disk(&app).starts_with(LOCKED));
        let _ = fs::remove_dir_all(&app);
        let _ = fs::remove_dir_all(&service);
    }

    #[test]
    fn a_host_that_never_was_has_no_key_to_turn_over() {
        let folder = folder("no-key");
        Key::of(&folder, Some(Safe::for_tests())).turn_over(Opens::Pc).expect("nothing to do");
        assert!(!folder.exists());
    }

    /// Armand's PC paired its first device on 2026-11-30, before devices
    /// had names: that device stays paired.
    #[test]
    fn devices_kept_before_they_had_names_are_still_paired() {
        let folder = folder("unnamed");
        let store = Store::new(&folder, Opens::Person);
        let certificate = pem::Pem::new("CERTIFICATE", vec![1, 2, 3]);
        store.keep_identity(&certificate, &pem::Pem::new("PRIVATE KEY", vec![4])).expect("kept");
        let device = pem::encode(&pem::Pem::new("CERTIFICATE", vec![7, 8]));
        let older = serde_json::json!({ "id": "an id", "devices": [device] });
        fs::write(folder.join(STATE), older.to_string()).expect("written");

        let kept = store.load().expect("the folder reads").expect("a host was here");
        let same = Paired { certificate: vec![7, 8], name: String::new(), rights: EVERY_RIGHT };
        assert_eq!(kept.devices, [same]);
        assert!(!kept.requires_encryption, "off until its owner turns it on");
        assert_eq!(kept.ends_idle_after, 0, "never until its owner says when");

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
        let store = Store::new(&folder, Opens::Person);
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
        let error = Store::new(&folder, Opens::Person).load().err().expect("nothing to start from");
        assert!(!error.to_string().contains("secret"), "{error}");
        let _ = fs::remove_dir_all(&folder);
    }
}
