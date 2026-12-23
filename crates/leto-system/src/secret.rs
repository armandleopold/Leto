//! What only the person signed in may read, whoever gets hold of the file:
//! the private keys Leto keeps in their profile.
//!
//! On Windows this is its Data Protection API, for the person and not for
//! the whole PC: what [`lock`] gives is opened by [`unlock`] in a program
//! of the same person, on the same PC. Elsewhere the permissions of the
//! file do that work, and there is nothing here to call.

use std::io;

/// Whether this system locks what it is given: [`lock`] and [`unlock`] are
/// errors where it does not.
pub const LOCKS: bool = cfg!(windows);

/// `plain`, as only the person signed in can open it again.
///
/// # Errors
///
/// When the system refuses, or has no such thing.
pub fn lock(plain: &[u8]) -> io::Result<Vec<u8>> {
    imp::lock(plain, imp::Opens::Person)
}

/// `plain`, as any program of this PC can open it again, and no other PC:
/// for a file that two accounts pass on, and that its folder protects.
///
/// # Errors
///
/// As [`lock`].
pub fn lock_for_pc(plain: &[u8]) -> io::Result<Vec<u8>> {
    imp::lock(plain, imp::Opens::Pc)
}

/// What [`lock`] or [`lock_for_pc`] was given.
///
/// # Errors
///
/// When `locked` comes from another person or another PC, was changed since,
/// or the system has no such thing.
pub fn unlock(locked: &[u8]) -> io::Result<Vec<u8>> {
    imp::unlock(locked)
}

#[cfg(windows)]
mod imp {
    use std::{io, ptr, slice};

    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_LOCAL_MACHINE, CRYPTPROTECT_UI_FORBIDDEN,
            CryptProtectData, CryptUnprotectData,
        },
    };

    /// Who opens what is locked.
    #[derive(Debug, Clone, Copy)]
    pub enum Opens {
        Person,
        Pc,
    }

    /// What Windows handed back, wiped and freed with this.
    struct Given(CRYPT_INTEGER_BLOB);

    impl Given {
        fn none() -> Self {
            Self(CRYPT_INTEGER_BLOB { cbData: 0, pbData: ptr::null_mut() })
        }

        fn copy(&self) -> Vec<u8> {
            if self.0.pbData.is_null() {
                return Vec::new();
            }
            // SAFETY: Windows wrote this many bytes there, and they are
            // freed with `self` only.
            unsafe { slice::from_raw_parts(self.0.pbData, self.0.cbData as usize) }.to_vec()
        }
    }

    impl Drop for Given {
        fn drop(&mut self) {
            if self.0.pbData.is_null() {
                return;
            }
            // SAFETY: this many bytes that Windows allocated for the caller,
            // who frees them with LocalFree, once.
            unsafe {
                ptr::write_bytes(self.0.pbData, 0, self.0.cbData as usize);
                LocalFree(self.0.pbData.cast());
            }
        }
    }

    /// `bytes` as Windows takes them. It only reads them.
    fn blob(bytes: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
        let size = u32::try_from(bytes.len()).map_err(io::Error::other)?;
        Ok(CRYPT_INTEGER_BLOB { cbData: size, pbData: bytes.as_ptr().cast_mut() })
    }

    pub fn lock(plain: &[u8], opens: Opens) -> io::Result<Vec<u8>> {
        let whose = match opens {
            Opens::Person => 0,
            Opens::Pc => CRYPTPROTECT_LOCAL_MACHINE,
        };
        let from = blob(plain)?;
        let mut to = Given::none();
        // SAFETY: `from` points into `plain`, which outlives the call and is
        // only read, and `to` is where Windows says what it allocated. No
        // window is ever shown. Without CRYPTPROTECT_LOCAL_MACHINE, the key
        // is the person's.
        let done = unsafe {
            CryptProtectData(
                &raw const from,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN | whose,
                &raw mut to.0,
            )
        };
        if done == 0 { Err(io::Error::last_os_error()) } else { Ok(to.copy()) }
    }

    pub fn unlock(locked: &[u8]) -> io::Result<Vec<u8>> {
        let from = blob(locked)?;
        let mut to = Given::none();
        // SAFETY: as in `lock`. No description is asked for.
        let done = unsafe {
            CryptUnprotectData(
                &raw const from,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &raw mut to.0,
            )
        };
        if done == 0 { Err(io::Error::last_os_error()) } else { Ok(to.copy()) }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::io;

    fn none<T>() -> io::Result<T> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "this system locks no secret for a person"))
    }

    #[derive(Debug, Clone, Copy)]
    pub enum Opens {
        Person,
        Pc,
    }

    pub fn lock(_plain: &[u8], _opens: Opens) -> io::Result<Vec<u8>> {
        none()
    }

    pub fn unlock(_locked: &[u8]) -> io::Result<Vec<u8>> {
        none()
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn what_is_locked_opens_again_and_is_not_in_clear() {
        let plain = b"a private key, as text";
        let locked = lock(plain).expect("Windows locks it");
        assert!(!locked.windows(plain.len()).any(|part| part == plain));
        assert_eq!(unlock(&locked).expect("Windows opens it"), plain);
        assert_eq!(unlock(&lock(b"").expect("nothing is locked too")).expect("and opens"), b"");
    }

    /// What is told apart is only who opens it: here, both do.
    #[test]
    fn what_is_locked_for_the_pc_opens_again_and_is_not_in_clear() {
        let plain = b"a private key, as text";
        let locked = lock_for_pc(plain).expect("Windows locks it");
        assert!(!locked.windows(plain.len()).any(|part| part == plain));
        assert_eq!(unlock(&locked).expect("Windows opens it"), plain);
    }

    #[test]
    fn what_was_changed_does_not_open() {
        let mut locked = lock(b"a private key").expect("Windows locks it");
        let last = locked.len() - 1;
        locked[last] ^= 1;
        assert!(unlock(&locked).is_err());
        assert!(unlock(b"never locked").is_err());
    }
}
