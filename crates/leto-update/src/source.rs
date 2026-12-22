//! What GitHub says of Leto's releases, and their files.

use std::{
    fs,
    io::{self, Read as _, Write as _},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use serde::Deserialize;

use crate::{Version, trial};

/// GitHub's word on Leto's latest release: never a draft, nor one marked as
/// for trying out.
const LATEST: &str = "https://api.github.com/repos/armandleopold/Leto/releases/latest";

/// Where the files of Leto's releases are. One that is said to be anywhere
/// else is not used.
const FILES: &str = "https://github.com/armandleopold/leto/releases/download/";

/// The longest answer read, and the largest file downloaded: several times
/// what they are.
const ANSWER_LIMIT: u64 = 4 * 1024 * 1024;
const FILE_LIMIT: u64 = 1024 * 1024 * 1024;

const CONNECT_WITHIN: Duration = Duration::from_secs(20);
const ANSWER_WITHIN: Duration = Duration::from_secs(60);
/// A slow line downloads some forty megabytes in this time.
const FILE_WITHIN: Duration = Duration::from_secs(60 * 60);

/// A release of Leto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// The page that says what is new.
    pub page: String,
    pub files: Vec<File>,
}

impl Release {
    pub fn file(&self, name: &str) -> Option<&File> {
        self.files.iter().find(|file| file.name == name)
    }
}

/// A file of a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub name: String,
    pub address: String,
    pub size: u64,
    /// Its SHA-256, in small letters.
    pub sha256: String,
}

/// Where releases come from.
#[derive(Debug)]
pub struct Source {
    agent: ureq::Agent,
    latest: String,
    files: String,
}

impl Default for Source {
    fn default() -> Self {
        match trial() {
            Some(address) => Self::at(&address),
            None => Self::new(LATEST.to_owned(), FILES.to_owned(), true),
        }
    }
}

impl Source {
    /// A stand-in for GitHub at `address`, which may be plain HTTP: it says
    /// its latest release at `/latest`.
    pub(crate) fn at(address: &str) -> Self {
        let address = address.trim_end_matches('/');
        Self::new(format!("{address}/latest"), format!("{address}/"), false)
    }

    fn new(latest: String, files: String, https_only: bool) -> Self {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(roots())
            .unversioned_rustls_crypto_provider(provider)
            .build();
        let agent = ureq::Agent::config_builder()
            .https_only(https_only)
            // GitHub wants a name, and gets no more than that.
            .user_agent("Leto")
            .timeout_connect(Some(CONNECT_WITHIN))
            .tls_config(tls)
            .build()
            .into();
        Self { agent, latest, files }
    }

    /// Leto's latest release.
    ///
    /// # Errors
    ///
    /// When GitHub does not answer, or says what Leto cannot read.
    pub fn latest(&self) -> io::Result<Release> {
        let mut answer = self
            .agent
            .get(&self.latest)
            .config()
            .timeout_global(Some(ANSWER_WITHIN))
            .build()
            .header("Accept", "application/vnd.github+json")
            .call()
            .map_err(io::Error::other)?;
        let text = answer
            .body_mut()
            .with_config()
            .limit(ANSWER_LIMIT)
            .read_to_string()
            .map_err(io::Error::other)?;
        self.read(&text)
    }

    /// The release in GitHub's answer. A file without a checksum, still on
    /// its way there, or from anywhere else is left out.
    fn read(&self, text: &str) -> io::Result<Release> {
        #[derive(Deserialize)]
        struct Said {
            tag_name: String,
            html_url: String,
            assets: Vec<Asset>,
        }
        #[derive(Deserialize)]
        struct Asset {
            name: String,
            size: u64,
            state: String,
            digest: Option<String>,
            browser_download_url: String,
        }

        let said: Said = serde_json::from_str(text)?;
        let version = Version::read(&said.tag_name).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the latest release, {:?}, has no version Leto reads", said.tag_name),
            )
        })?;
        let files = said.assets.into_iter().filter_map(|asset| {
            let sha256 = asset.digest?.strip_prefix("sha256:")?.to_ascii_lowercase();
            let whole = sha256.len() == 64 && sha256.bytes().all(|byte| byte.is_ascii_hexdigit());
            // GitHub writes the name of the repository in either case.
            let ours = asset
                .browser_download_url
                .get(..self.files.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(&self.files));
            (whole && ours && asset.state == "uploaded").then_some(File {
                name: asset.name,
                address: asset.browser_download_url,
                size: asset.size,
                sha256,
            })
        });
        Ok(Release { version, page: said.html_url, files: files.collect() })
    }

    /// Downloads `file` into `folder`, and returns where it is once it is
    /// the very file GitHub spoke of. Nothing stays there otherwise.
    ///
    /// # Errors
    ///
    /// When it cannot be downloaded or written, or is another file.
    pub fn download(&self, file: &File, folder: &Path) -> io::Result<PathBuf> {
        // The name goes on this disk: a plain one, or none.
        if Path::new(&file.name).file_name() != Some(file.name.as_ref()) || file.size > FILE_LIMIT {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a file of a release"));
        }
        fs::create_dir_all(folder)?;
        let path = folder.join(&file.name);
        let written = self.write(file, &path);
        if written.is_err() {
            let _ = fs::remove_file(&path);
        }
        written.map(|()| path)
    }

    fn write(&self, file: &File, path: &Path) -> io::Result<()> {
        let mut answer = self
            .agent
            .get(&file.address)
            .config()
            .timeout_global(Some(FILE_WITHIN))
            .build()
            .call()
            .map_err(io::Error::other)?;
        // One byte more than it should be is enough to know that it is not.
        let mut body = answer.body_mut().with_config().limit(u64::MAX).reader().take(file.size + 1);
        let mut to = fs::File::create(path)?;
        let mut sum = ring::digest::Context::new(&ring::digest::SHA256);
        let mut size = 0;
        let mut piece = vec![0; 64 * 1024];
        loop {
            let read = body.read(&mut piece)?;
            if read == 0 {
                break;
            }
            size += read as u64;
            sum.update(&piece[..read]);
            to.write_all(&piece[..read])?;
        }
        to.sync_all()?;
        let sum: String = sum.finish().as_ref().iter().map(|byte| format!("{byte:02x}")).collect();
        if size != file.size || sum != file.sha256 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is not the file GitHub spoke of", file.name),
            ));
        }
        Ok(())
    }
}

/// Whom to trust to be GitHub: whom the system trusts.
#[cfg(not(target_os = "android"))]
fn roots() -> ureq::tls::RootCerts {
    ureq::tls::RootCerts::PlatformVerifier
}

/// The certificates Android keeps in its folders, the newest first.
#[cfg(target_os = "android")]
fn roots() -> ureq::tls::RootCerts {
    let folder = ["/apex/com.android.conscrypt/cacerts", "/system/etc/security/cacerts"]
        .into_iter()
        .find_map(|folder| fs::read_dir(folder).ok());
    let certificates: Vec<_> = folder
        .into_iter()
        .flatten()
        .filter_map(|entry| fs::read(entry.ok()?.path()).ok())
        .filter_map(|file| ureq::tls::Certificate::from_pem(&file).ok())
        .collect();
    ureq::tls::RootCerts::new_with_certs(&certificates)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{io::BufRead as _, net::TcpListener, thread};

    use super::*;

    /// Serves `answers`, each at its path, for as long as the tests run.
    /// Returns its address.
    pub(crate) fn serve(answers: impl FnOnce(&str) -> Vec<(String, Vec<u8>)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = format!("http://{}", listener.local_addr().expect("an address"));
        let answers = answers(&address);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut lines = io::BufReader::new(&stream).lines();
                let asked = lines.next().and_then(Result::ok).unwrap_or_default();
                // The rest of the question, up to its empty line.
                for line in lines {
                    if line.map_or(true, |line| line.is_empty()) {
                        break;
                    }
                }
                let path = asked.split(' ').nth(1).unwrap_or_default();
                let answer = answers.iter().find(|(at, _)| at == path);
                let (status, body) = answer
                    .map_or(("404 Not Found", &[][..]), |(_, body)| ("200 OK", body.as_slice()));
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body));
            }
        });
        address
    }

    pub(crate) fn sha256(bytes: &[u8]) -> String {
        let sum = ring::digest::digest(&ring::digest::SHA256, bytes);
        sum.as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn asset(name: &str, address: &str, digest: Option<&str>, state: &str) -> serde_json::Value {
        serde_json::json!({
            "name": name, "size": 5, "state": state, "digest": digest,
            "browser_download_url": address,
        })
    }

    #[test]
    fn only_files_that_can_be_checked_and_are_letos_are_kept() {
        let sum = format!("sha256:{}", sha256(b"hello"));
        let ours = "https://github.com/armandleopold/Leto/releases/download/v9.0.0/";
        let assets = [
            asset("good", &format!("{ours}good"), Some(&sum), "uploaded"),
            asset("unsummed", &format!("{ours}unsummed"), None, "uploaded"),
            asset("odd", &format!("{ours}odd"), Some("sha256:12"), "uploaded"),
            asset("coming", &format!("{ours}coming"), Some(&sum), "starter"),
            asset("away", "https://example.org/away", Some(&sum), "uploaded"),
        ];
        let text = serde_json::json!({
            "tag_name": "v9.0.0", "html_url": "https://example.org/notes", "assets": assets,
        });
        let release = Source::default().read(&text.to_string()).expect("a release");
        assert_eq!(release.version.to_string(), "9.0.0");
        let names: Vec<_> = release.files.iter().map(|file| file.name.as_str()).collect();
        assert_eq!(names, ["good"]);
        assert!(Source::default().read("{}").is_err());
    }

    #[test]
    fn a_file_that_is_not_the_one_spoken_of_is_not_kept() {
        let address = serve(|_| vec![("/a".to_owned(), b"hello".to_vec())]);
        let folder = std::env::temp_dir().join(format!("leto-download-{}", std::process::id()));
        let source = Source::at(&address);
        let good = File {
            name: "a".to_owned(),
            address: format!("{address}/a"),
            size: 5,
            sha256: sha256(b"hello"),
        };
        let path = source.download(&good, &folder).expect("the file");
        assert_eq!(fs::read(&path).expect("written"), b"hello");

        let others = [
            File { sha256: sha256(b"other"), ..good.clone() },
            File { size: 4, ..good.clone() },
            File { size: 6, ..good.clone() },
            File { address: format!("{address}/none"), ..good.clone() },
        ];
        for other in others {
            assert!(source.download(&other, &folder).is_err(), "{other:?}");
            assert!(!path.exists(), "{other:?}");
        }
        let astray = File { name: "../a".to_owned(), ..good };
        assert!(source.download(&astray, &folder).is_err());
        fs::remove_dir_all(&folder).expect("ours");
    }
}
