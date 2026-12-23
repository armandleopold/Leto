//! The private keys Leto keeps on disk, locked for the person signed in
//! where the system does that ([`leto_system::secret`]: Windows). Elsewhere
//! the file is readable by its owner alone, and holds them as text.

use std::{fmt::Write as _, io, path::Path};

use leto_system::secret;

type Turn = fn(&[u8]) -> io::Result<Vec<u8>>;

/// How a system locks a secret, and opens it again.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Safe {
    lock: Turn,
    unlock: Turn,
}

impl Safe {
    /// The one of this system, if it has one.
    pub fn of_this_system() -> Option<Self> {
        secret::LOCKS.then_some(Self { lock: secret::lock, unlock: secret::unlock })
    }

    /// `plain` locked, as text to write in a file. Opened again before it is
    /// given, since what it replaces may be the only copy.
    pub fn lock(self, plain: &[u8]) -> io::Result<String> {
        let failed =
            |error: io::Error| io::Error::other(format!("the system did not lock a key: {error}"));
        let locked = (self.lock)(plain).map_err(failed)?;
        if (self.unlock)(&locked).map_err(failed)? != plain {
            return Err(io::Error::other("the system did not give back the key it locked"));
        }
        Ok(locked.iter().fold(String::new(), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        }))
    }

    /// What was locked, or nothing when it does not open.
    pub fn unlock(self, locked: &str) -> Option<String> {
        let digits = locked.trim().as_bytes();
        if !digits.len().is_multiple_of(2) {
            return None;
        }
        let bytes: Option<Vec<u8>> = digits
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
            .collect();
        match (self.unlock)(&bytes?) {
            Ok(plain) => String::from_utf8(plain).ok(),
            Err(error) => {
                log::warn!("the system did not open a key it locked: {error}");
                None
            }
        }
    }
}

/// What the person is told when the key in `path` does not open. The file is
/// left as it is: it opens again in the account it belongs to.
pub(crate) fn closed(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "the private key in {} does not open. Only the Windows account that made it can open \
             it, on the same PC: it may come from another account or another PC, or the password \
             of the account was reset. Leto left the file as it is. To start over and pair this \
             device again, move it elsewhere",
            path.display()
        ),
    )
}

#[cfg(test)]
impl Safe {
    /// One that turns every byte around: enough to tell what is locked from
    /// what is not.
    pub fn for_tests() -> Self {
        Self { lock: turned, unlock: turned }
    }

    pub fn that_never_locks() -> Self {
        Self { lock: refused, unlock: turned }
    }

    pub fn that_never_opens() -> Self {
        Self { lock: turned, unlock: refused }
    }
}

#[cfg(test)]
#[allow(clippy::unnecessary_wraps)]
fn turned(bytes: &[u8]) -> io::Result<Vec<u8>> {
    Ok(bytes.iter().map(|byte| !byte).collect())
}

#[cfg(test)]
fn refused(_bytes: &[u8]) -> io::Result<Vec<u8>> {
    Err(io::Error::from(io::ErrorKind::PermissionDenied))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_not_what_was_locked_does_not_open() {
        let safe = Safe::for_tests();
        let locked = safe.lock("clé".as_bytes()).expect("it locks");
        assert_eq!(safe.unlock(&locked).as_deref(), Some("clé"));
        // Half a letter, for the last.
        for text in ["abc", "zz", "é0", &locked[4..6]] {
            assert_eq!(safe.unlock(text), None, "{text}");
        }
    }
}
