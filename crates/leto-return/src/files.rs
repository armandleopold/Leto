//! Files sent from a device to the PC it watches.
//!
//! A host that takes files says so in its `info` (`"files":true` in what
//! it takes), and a device then puts each file with one request on Leto's
//! API, inside the TLS of the pairing like the rest of it:
//!
//! `PUT /leto/v1/files?path=Documents%2Freport.pdf&batch=1f2e` with the
//! file as the body and its length in `Content-Length`.
//!
//! - `path` is where the file goes, under the folder the host puts files
//!   in (the desktop of the person signed in on a Windows PC): a name, or
//!   folders and a name, split by `/`. The host makes it safe for its
//!   system ([`clean`]) and never lets it out of that folder.
//! - `batch` is the same for the files dropped together. A folder of the
//!   batch whose name is taken on the PC goes in a new one, `Documents
//!   (2)`, for every file of the batch, rather than among files that were
//!   there. A file whose name is taken gets a number the same way. Nothing
//!   on the PC is ever written over.
//!
//! The host answers `201` with a [`Saved`]: where the file went, which may
//! not be the path asked for. Or a status alone: 400 for a path that names
//! nothing, 403 when the owner does not let this device send files, 411
//! without a length, 503 when there is nowhere to put them (nobody is
//! signed in on the PC), 507 when the PC has no room left.
//!
//! The file is written beside where it goes under a name of its own, and
//! takes its name once all of it arrived: a device that stops halfway
//! leaves nothing behind.

use serde::{Deserialize, Serialize};

pub const FILES_PATH: &str = "/leto/v1/files";

/// The most folders a path may go down. Deeper is not a folder anyone
/// dropped, and the host refuses it.
pub const DEEPEST: usize = 32;

/// The longest name of a file or folder the host makes, in characters.
/// Windows takes 255; the number a taken name gets has to fit.
const LONGEST_NAME: usize = 200;

/// What a host says of a file it took.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    /// Where it went, under the folder files go to, folders split by `/`.
    pub path: String,
}

/// The path and query that put a file at `path`, one of the batch
/// `batch`.
pub fn put(path: &str, batch: u64) -> String {
    format!("{FILES_PATH}?path={}&batch={batch:x}", encode(path))
}

/// What a request to put a file says: where it goes and its batch.
pub fn asked(query: &str) -> Option<(String, u64)> {
    let (mut path, mut batch) = (None, 0);
    for (name, value) in query.split('&').filter_map(|pair| pair.split_once('=')) {
        match name {
            "path" => path = decode(value),
            "batch" => batch = u64::from_str_radix(value, 16).ok()?,
            _ => {}
        }
    }
    Some((path?, batch))
}

/// `text` as a query carries it: every byte but letters, digits and
/// `-._~` as `%` and two digits.
fn encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// The text a query carries, when it is text.
fn decode(encoded: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut rest = encoded.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        match byte {
            b'%' => {
                let digits = after.get(..2)?;
                // Digits only: a number may otherwise be written with a sign.
                if !digits.iter().all(u8::is_ascii_hexdigit) {
                    return None;
                }
                bytes.push(u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?);
                rest = &after[2..];
            }
            b'+' => {
                bytes.push(b' ');
                rest = after;
            }
            _ => {
                bytes.push(byte);
                rest = after;
            }
        }
    }
    String::from_utf8(bytes).ok()
}

/// The folders and the name of `path`, made safe for any system: never
/// out of the folder files go to, and nothing Windows refuses or reads as
/// something else. `None` for a path that names nothing, or goes deeper
/// than [`DEEPEST`].
///
/// A character Windows refuses in a name becomes `_`, dots and spaces at
/// the end go (Windows drops them), and a name Windows keeps for a device
/// (`CON`, `COM1.txt`) starts with `_`. `.` and `..` name nothing: a path
/// that holds one is refused, not walked.
pub fn clean(path: &str) -> Option<Vec<String>> {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|part| !part.is_empty()).collect();
    if parts.is_empty() || parts.len() > DEEPEST + 1 {
        return None;
    }
    parts.into_iter().map(clean_name).collect()
}

fn clean_name(name: &str) -> Option<String> {
    if name == "." || name == ".." {
        return None;
    }
    let mut cleaned: String = name
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .take(LONGEST_NAME)
        .collect();
    let kept = cleaned.trim_end_matches(['.', ' ']).len();
    cleaned.truncate(kept);
    if cleaned.is_empty() {
        return None;
    }
    let stem = cleaned.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let kept_for_devices =
        matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
            || ["COM", "LPT"].iter().any(|start| {
                stem.strip_prefix(start).is_some_and(|number| {
                    matches!(
                        number,
                        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
            });
    if kept_for_devices {
        cleaned.insert(0, '_');
    }
    Some(cleaned)
}

/// `name` with the number `n` a taken name gets, before its extension:
/// `report (2).pdf`. A name that starts with its only dot has no
/// extension.
pub fn numbered(name: &str, n: u32) -> String {
    match name.rfind('.').filter(|at| *at > 0) {
        Some(at) => format!("{} ({n}){}", &name[..at], &name[at..]),
        None => format!("{name} ({n})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_goes_and_comes_back_whatever_it_holds() {
        for path in ["report.pdf", "Mes documents/été 2026/a&b=c?.txt", "100% + 1#", "日本/語"]
        {
            let target = put(path, 0x1f2e);
            let (_, query) = target.split_once('?').expect("a query");
            assert!(!query.contains(['/', ' ', '?', '#']), "{query}");
            assert_eq!(asked(query), Some((path.to_owned(), 0x1f2e)), "{query}");
        }
        assert_eq!(put("a b/c", 255), "/leto/v1/files?path=a%20b%2Fc&batch=ff");
    }

    #[test]
    fn a_query_that_is_not_one_asks_nothing() {
        assert_eq!(asked("batch=1"), None);
        assert_eq!(asked("path=%zz"), None);
        assert_eq!(asked("path=%4"), None);
        assert_eq!(asked("path=%+1"), None);
        // Not UTF-8.
        assert_eq!(asked("path=%FF"), None);
        assert_eq!(asked("path=a&batch=-1"), None);
        // No batch is a batch of its own.
        assert_eq!(asked("path=a"), Some(("a".to_owned(), 0)));
        assert_eq!(asked("later=1&path=a+b"), Some(("a b".to_owned(), 0)));
    }

    #[test]
    fn a_path_never_leaves_the_folder() {
        assert_eq!(clean("../secret"), None);
        assert_eq!(clean("a/../../b"), None);
        assert_eq!(clean("a/./b"), None);
        assert_eq!(clean(""), None);
        assert_eq!(clean("///"), None);
        // A path that starts at the root or at a drive stays inside.
        assert_eq!(clean("/etc/passwd"), Some(vec!["etc".to_owned(), "passwd".to_owned()]));
        assert_eq!(clean("C:\\Windows\\x"), Some(vec!["C_".into(), "Windows".into(), "x".into()]));
        assert_eq!(clean("\\\\server\\share"), Some(vec!["server".into(), "share".into()]));
        let deep = vec!["a"; DEEPEST + 2].join("/");
        assert_eq!(clean(&deep), None);
        assert!(clean(&vec!["a"; DEEPEST + 1].join("/")).is_some());
    }

    #[test]
    fn a_name_windows_refuses_is_made_one_it_takes() {
        let one = |name: &str| clean(name).map(|mut parts| parts.remove(0));
        assert_eq!(one("a<b>c:d\"e|f?g*h"), Some("a_b_c_d_e_f_g_h".to_owned()));
        assert_eq!(one("tab\there"), Some("tab_here".to_owned()));
        assert_eq!(one("notes. . "), Some("notes".to_owned()));
        assert_eq!(one("..."), None);
        assert_eq!(one(" "), None);
        assert_eq!(one("CON"), Some("_CON".to_owned()));
        assert_eq!(one("com1.txt"), Some("_com1.txt".to_owned()));
        assert_eq!(one("Lpt9"), Some("_Lpt9".to_owned()));
        assert_eq!(one("NUL .tar.gz"), Some("_NUL .tar.gz".to_owned()));
        assert_eq!(one("CONSOLE.txt"), Some("CONSOLE.txt".to_owned()));
        assert_eq!(one("COM10"), Some("COM10".to_owned()));
        assert_eq!(one(".gitignore"), Some(".gitignore".to_owned()));
        let long = "é".repeat(300);
        assert_eq!(one(&long).map(|name| name.chars().count()), Some(LONGEST_NAME));
    }

    #[test]
    fn a_taken_name_gets_a_number_before_its_extension() {
        assert_eq!(numbered("report.pdf", 2), "report (2).pdf");
        assert_eq!(numbered("archive.tar.gz", 3), "archive.tar (3).gz");
        assert_eq!(numbered("Documents", 2), "Documents (2)");
        assert_eq!(numbered(".gitignore", 2), ".gitignore (2)");
    }

    #[test]
    fn what_a_host_saved_reads_back() {
        let saved = Saved { path: "Documents (2)/report.pdf".to_owned() };
        let text = serde_json::to_string(&saved).expect("no map keys to refuse");
        assert_eq!(text, r#"{"path":"Documents (2)/report.pdf"}"#);
        assert_eq!(serde_json::from_str::<Saved>(&text).ok(), Some(saved));
    }
}
