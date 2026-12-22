//! Leto's installer for Windows, made from the files of a release by NSIS
//! (3.09 or later), on Windows or on Linux: see `installer/leto.nsi`.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use sha2::{Digest as _, Sha256};

/// The driver of virtual screens, in `installer/sudovda`, as Apollo 0.4.6
/// installs it: each file and its SHA-256.
const SUDOVDA: [(&str, &str); 4] = [
    ("SudoVDA.dll", "47ee263cb5de9382c6630a2d7f3dafec4a49419f953beec869ca5dd0c460ff63"),
    ("SudoVDA.inf", "ad69ac682756f0cf339b081fac7e6e8159fdf2ca01ca69df8945c7246c286925"),
    ("sudovda.cat", "2f9189de5604bec9d86f51640cc540639e394d9ad0f8e689129375e95f2d22f8"),
    ("sudovda.cer", "6accdcd519f6179d967db4eaa20ecf25a732ba30e87f4cffebc768b2c13c9007"),
];

/// The driver of virtual gamepads, from who makes it, and its SHA-256.
const VIGEMBUS: &str = "https://github.com/nefarius/ViGEmBus/releases/download/v1.21.442.0/\
                        ViGEmBus_1.21.442_x64_x86_arm64.exe";
const VIGEMBUS_SHA256: &str = "155c50f1eec07bdc28d2f61a3e3c2c6c132fee7328412de224695f89143316bc";

/// Makes the installer: `installer <version> <folder> <installer.exe>`.
/// The folder holds what goes in `C:\Program Files\Leto`, as in the zip of a
/// release.
pub fn make(arguments: &[String]) -> Result<(), String> {
    let [version, files, out] = arguments else {
        return Err("installer <version> <folder> <installer.exe>".to_owned());
    };
    let files = Path::new(files);
    if !files.join("leto.exe").is_file() {
        return Err(format!("no leto.exe in {}", files.display()));
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let work = root.join("target/installer");
    if work.exists() {
        fs::remove_dir_all(&work).map_err(because("empty target/installer"))?;
    }
    fs::create_dir_all(work.join("sudovda")).map_err(because("make target/installer"))?;

    // NSIS reads paths from where its script is: everything goes beside it.
    copy_folder(files, &work.join("leto")).map_err(because("copy the files of Leto"))?;
    for (name, expected) in SUDOVDA {
        let from = root.join("installer/sudovda").join(name);
        check(&from, expected)?;
        fs::copy(&from, work.join("sudovda").join(name)).map_err(because(name))?;
    }
    for from in ["installer/leto.nsi", "assets/brand/windows/leto.ico"] {
        let from = root.join(from);
        let name = from.file_name().ok_or("a file has no name")?;
        fs::copy(&from, work.join(name)).map_err(because("copy the script of the installer"))?;
    }
    let vigembus = work.join("vigembus.exe");
    run(Command::new("curl")
        .args(["--fail", "--silent", "--show-error", "--location", "--retry", "5", "--output"])
        .arg(&vigembus)
        .arg(VIGEMBUS))?;
    check(&vigembus, VIGEMBUS_SHA256)?;

    let mut nsis = Command::new(makensis());
    // On Windows makensis reads a script in the system's own code page unless
    // told, and the accents of the French texts come out wrong.
    nsis.current_dir(&work)
        .args(["-V3", "-WX", "-INPUTCHARSET", "UTF8"])
        .arg(format!("-DVERSION={version}"));
    // A build made on Linux needs libraries of its own beside it.
    let has_libraries = fs::read_dir(work.join("leto"))
        .map_err(because("read the files of Leto"))?
        .flatten()
        .any(|entry| entry.path().extension().is_some_and(|end| end == "dll"));
    if has_libraries {
        nsis.arg("-DLIBRARIES");
    }
    run(nsis.arg("leto.nsi"))?;

    let out = Path::new(out);
    if let Some(folder) = out.parent() {
        fs::create_dir_all(folder).map_err(because("make the folder of the installer"))?;
    }
    fs::copy(work.join("leto-setup.exe"), out).map_err(because("copy the installer"))?;
    println!("xtask: made {}", out.display());
    Ok(())
}

/// Where NSIS is: its installer for Windows does not put it on the `PATH`.
fn makensis() -> PathBuf {
    env::var_os("ProgramFiles(x86)")
        .map(|programs| Path::new(&programs).join("NSIS").join("makensis.exe"))
        .filter(|program| program.is_file())
        .unwrap_or_else(|| PathBuf::from("makensis"))
}

/// Holds the file at `path` to the SHA-256 it had when it was chosen.
fn check(path: &Path, expected: &str) -> Result<(), String> {
    let data = fs::read(path).map_err(because(&path.display().to_string()))?;
    let found: String = Sha256::digest(&data).iter().map(|byte| format!("{byte:02x}")).collect();
    if found == expected {
        Ok(())
    } else {
        Err(format!("{} has the SHA-256 {found}, not {expected}", path.display()))
    }
}

fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let to = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_folder(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

fn because(what: &str) -> impl Fn(io::Error) -> String {
    move |error| format!("{what}: {error}")
}

fn run(command: &mut Command) -> Result<(), String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let status = command.status().map_err(because(&name))?;
    if status.success() { Ok(()) } else { Err(format!("{name}: {status}")) }
}
