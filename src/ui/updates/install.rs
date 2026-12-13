use super::{curl, UpdateProxy};
use semver::Version;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const APP_NAME: &str = "VeloCommand.app";
const APP_ID: &str = "dev.velocommand.filemanager";

pub(super) struct PreparedUpdate {
    dmg: File,
    destination: PathBuf,
    version: Version,
}

pub(super) fn current_bundle() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let executable = std::env::current_exe().ok()?;
    let bundle = executable.ancestors().nth(3)?;
    (bundle.extension().is_some_and(|ext| ext == "app")
        && executable.strip_prefix(bundle).ok()? == Path::new("Contents/MacOS/velocommand"))
    .then(|| bundle.to_path_buf())
}

impl PreparedUpdate {
    pub(super) fn download(
        destination: PathBuf,
        version: Version,
        url: &str,
        digest: [u8; 32],
        proxy: &UpdateProxy,
    ) -> io::Result<Self> {
        let destination = destination.canonicalize()?;
        let parent = destination
            .parent()
            .ok_or_else(|| invalid("Missing app directory"))?;
        // The anonymous file is discarded even if the app quits before the download finishes.
        let mut dmg = tempfile::tempfile_in(parent)?;
        signing_requirement(&destination)?;
        let mut command = curl(proxy).ok_or_else(|| invalid("Invalid update proxy"))?;
        run(command
            .args([
                "--fail",
                "--location",
                "--proto-redir",
                "=https",
                "--max-redirs",
                "4",
                "--max-time",
                "180",
                "--max-filesize",
                "268435456",
            ])
            .stdout(Stdio::from(dmg.try_clone()?))
            .arg(url))?;
        dmg.rewind()?;
        verify_digest(&mut dmg, digest)?;
        dmg.rewind()?;
        Ok(Self {
            dmg,
            destination,
            version,
        })
    }

    pub(super) fn install(mut self) -> io::Result<PathBuf> {
        let parent = self
            .destination
            .parent()
            .ok_or_else(|| invalid("Missing app directory"))?;
        if !self
            .version
            .cmp_precedence(&bundle_version(&self.destination)?)
            .is_gt()
        {
            return Ok(self.destination);
        }
        let staging = tempfile::Builder::new()
            .prefix(".velocommand-update-")
            .tempdir_in(parent)?;
        let dmg = staging.path().join("update.dmg");
        io::copy(&mut self.dmg, &mut File::create(&dmg)?)?;
        stage_bundle(&dmg, staging.path())?;
        replace_bundle(
            &staging.path().join(APP_NAME),
            &self.destination,
            &self.version,
        )?;
        Ok(self.destination)
    }
}

#[cfg(target_os = "macos")]
fn replace_bundle(staged: &Path, destination: &Path, version: &Version) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};

    let parent = destination
        .parent()
        .ok_or_else(|| invalid("Missing app directory"))?;
    let lock = File::open(parent)?;
    // The parent directory has a stable inode while competing updater instances swap bundles.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if !version
        .cmp_precedence(&bundle_version(destination)?)
        .is_gt()
    {
        return Ok(());
    }
    verify_bundle(staged, version, &signing_requirement(destination)?)?;
    let staged = CString::new(staged.as_os_str().as_bytes())?;
    let destination = CString::new(destination.as_os_str().as_bytes())?;
    // Both paths are on the same volume. A failed swap preserves the installed bundle.
    if unsafe { libc::renamex_np(staged.as_ptr(), destination.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn replace_bundle(_: &Path, _: &Path, _: &Version) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Automatic updates require macOS",
    ))
}

fn verify_digest(dmg: &mut File, expected: [u8; 32]) -> io::Result<()> {
    let mut hasher = Sha256::new();
    io::copy(dmg, &mut hasher)?;
    let actual: [u8; 32] = hasher.finalize().into();
    if actual != expected {
        return Err(invalid("Update DMG checksum mismatch"));
    }
    Ok(())
}

fn stage_bundle(dmg: &Path, staging: &Path) -> io::Result<()> {
    let mount = staging.join("volume");
    fs::create_dir(&mount)?;
    run(Command::new("/usr/bin/hdiutil")
        .args([
            "attach",
            "-readonly",
            "-nobrowse",
            "-noautoopen",
            "-mountpoint",
        ])
        .arg(&mount)
        .arg(dmg))?;
    let source = mount.join(APP_NAME);
    let staged = staging.join(APP_NAME);
    // HFS images can add Finder metadata that strict signature verification rejects.
    let copy = if source.is_dir() && !source.is_symlink() {
        run(Command::new("/usr/bin/ditto")
            .args(["--norsrc", "--qtn"])
            .arg(source)
            .arg(&staged))
        .map(|_| ())
    } else {
        Err(invalid("The update DMG does not contain VeloCommand.app"))
    };
    let detach = run(Command::new("/usr/bin/hdiutil").arg("detach").arg(&mount)).or_else(|_| {
        run(Command::new("/usr/bin/hdiutil")
            .args(["detach", "-force"])
            .arg(&mount))
    });
    copy.and(detach.map(|_| ()))
}

fn signing_requirement(installed: &Path) -> io::Result<String> {
    let output = run(Command::new("/usr/bin/codesign")
        .args(["-d", "--verbose=4"])
        .arg(installed))?;
    let details = String::from_utf8_lossy(&output.stderr);
    let team = details
        .lines()
        .find_map(|line| line.strip_prefix("TeamIdentifier="));
    let identifier = format!("identifier \"{APP_ID}\"");
    match team {
        Some("not set") => Ok(identifier),
        Some(team) if team.len() == 10 && team.bytes().all(|byte| byte.is_ascii_alphanumeric()) => {
            Ok(format!("{identifier} and anchor apple generic and certificate leaf[subject.OU] = \"{team}\""))
        }
        _ => Err(invalid("Cannot determine the installed app signing identity")),
    }
}

fn bundle_version(bundle: &Path) -> io::Result<Version> {
    let output = run(Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print :CFBundleShortVersionString"])
        .arg(bundle.join("Contents/Info.plist")))?;
    Version::parse(String::from_utf8_lossy(&output.stdout).trim())
        .map_err(|_| invalid("Invalid app bundle version"))
}

fn verify_bundle(bundle: &Path, version: &Version, requirement: &str) -> io::Result<()> {
    if !bundle.is_dir() || bundle.is_symlink() || &bundle_version(bundle)? != version {
        return Err(invalid("Update does not contain the expected app version"));
    }
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict", "-R"])
        .arg(format!("={requirement}"))
        .arg(bundle))?;
    Ok(())
}

fn run(command: &mut Command) -> io::Result<Output> {
    let output = command.output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "{:?} failed ({})",
            command.get_program(),
            output.status
        )));
    }
    Ok(output)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn checksum_must_match_before_installation() {
        let dmg = tempfile::NamedTempFile::new().unwrap();
        fs::write(dmg.path(), b"disk image fixture").unwrap();
        verify_digest(
            &mut File::open(dmg.path()).unwrap(),
            Sha256::digest(b"disk image fixture").into(),
        )
        .unwrap();
        assert!(verify_digest(&mut File::open(dmg.path()).unwrap(), [0; 32]).is_err());
    }

    #[test]
    fn swaps_a_verified_bundle_and_rejects_a_downgrade() {
        fn create_bundle(path: &Path, version: &Version) {
            let contents = path.join("Contents");
            fs::create_dir_all(contents.join("MacOS")).unwrap();
            fs::copy("/usr/bin/true", contents.join("MacOS/velocommand")).unwrap();
            fs::write(
                contents.join("Info.plist"),
                format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict>\
                 <key>CFBundleIdentifier</key><string>{APP_ID}</string>\
                 <key>CFBundleExecutable</key><string>velocommand</string>\
                 <key>CFBundlePackageType</key><string>APPL</string>\
                 <key>CFBundleShortVersionString</key><string>{version}</string>\
                 </dict></plist>"
                ),
            )
            .unwrap();
            run(Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-"])
                .arg(path))
            .unwrap();
        }

        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join(APP_NAME);
        let older = Version::new(1, 0, 0);
        let newer = Version::new(2, 0, 0);
        create_bundle(&destination, &older);

        for version in [&newer, &older] {
            let staging = tempfile::tempdir_in(root.path()).unwrap();
            let staged = staging.path().join(APP_NAME);
            create_bundle(&staged, version);
            replace_bundle(&staged, &destination, version).unwrap();
            assert_eq!(bundle_version(&destination).unwrap(), newer);
        }
    }
}
