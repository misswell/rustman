use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::UpdateError::{self, MacosInstall};

const HDUTIL: &str = "/usr/bin/hdiutil";
const DITTO: &str = "/usr/bin/ditto";
const CODESIGN: &str = "/usr/bin/codesign";
const SPCTL: &str = "/usr/sbin/spctl";

/// The `.app` directory containing the running executable, when there is one.
pub(crate) fn app_bundle_root(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .find(|part| {
            part.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
        })
        .map(Path::to_path_buf)
}

/// Replaces a running signed `.app` bundle with the app from the release DMG.
///
/// Swapping only the executable would invalidate the bundle signature and
/// can deny access to Keychain-backed encryption keys. Staging a copy from the
/// verified DMG next to the destination keeps the swap on one filesystem, and
/// checking the staged app's signature and Gatekeeper assessment before the
/// swap ensures a broken bundle never replaces a working one.
pub(crate) fn install_app_bundle(dmg: &[u8], bundle: &Path) -> Result<(), UpdateError> {
    let parent = bundle.parent().ok_or(UpdateError::MacosAppBundle)?;
    let name = bundle.file_name().ok_or(UpdateError::MacosAppBundle)?;
    let current = team_identifier(bundle).map_err(|_| UpdateError::MacosAppBundle)?;
    if current == "not set" || current.is_empty() {
        // Ad-hoc signatures do not have a stable designated requirement, so
        // replacing the bundle could still lose access to saved keys.
        return Err(UpdateError::MacosAppBundle);
    }

    let unique = format!("{}-{}", std::process::id(), nonce());
    let probe = parent.join(format!(".rustmanx-update-{unique}-probe"));
    std::fs::create_dir(&probe).map_err(|error| {
        if is_read_only(&error) {
            UpdateError::MacosAppBundle
        } else {
            UpdateError::MacosInstall(format!(
                "couldn't write next to {}: {error}",
                bundle.display()
            ))
        }
    })?;
    let _ = std::fs::remove_dir(&probe);

    let staging = parent.join(format!(".rustmanx-update-{unique}.app"));
    let backup = parent.join(format!(".rustmanx-update-{unique}.old"));
    let mount_dir = TempDir::new()?;
    let dmg_path = mount_dir.path().join("update.dmg");
    let mount_point = mount_dir.path().join("mount");
    std::fs::create_dir(&mount_point)?;
    std::fs::write(&dmg_path, dmg)?;

    let attach = Command::new(HDUTIL)
        .args([
            "attach",
            "-nobrowse",
            "-readonly",
            "-noautoopen",
            "-mountpoint",
        ])
        .arg(&mount_point)
        .arg(&dmg_path)
        .output()?;
    if !attach.status.success() {
        return Err(MacosInstall(format!(
            "could not mount the update DMG: {}",
            output_summary(&attach)
        )));
    }
    let _mount = MountGuard(mount_point.clone());
    let source = find_app(&mount_point, name)?;

    let staging_guard = Cleanup::new(staging.clone());
    let copy = Command::new(DITTO).arg(&source).arg(&staging).output()?;
    if !copy.status.success() {
        return Err(MacosInstall(format!(
            "could not copy the updated app: {}",
            output_summary(&copy)
        )));
    }
    verify_bundle(&staging, &current)?;

    std::fs::rename(bundle, &backup).map_err(|error| {
        if is_read_only(&error) {
            UpdateError::MacosAppBundle
        } else {
            UpdateError::MacosInstall(format!(
                "couldn't move the running app bundle aside: {error}"
            ))
        }
    })?;
    if let Err(error) = std::fs::rename(&staging, bundle) {
        let restored = std::fs::rename(&backup, bundle);
        return Err(MacosInstall(match restored {
            Ok(()) => format!("couldn't put the updated app bundle in place: {error}"),
            Err(restore_error) => format!(
                "couldn't put the updated app bundle in place ({error}), and couldn't restore {} ({restore_error})",
                backup.display()
            ),
        }));
    }
    staging_guard.disarm();
    if let Err(error) = std::fs::remove_dir_all(&backup) {
        log::warn!(
            "could not remove the previous app bundle {}: {error}",
            backup.display()
        );
    }
    Ok(())
}

fn verify_bundle(staging: &Path, current_team: &str) -> Result<(), UpdateError> {
    let verify = Command::new(CODESIGN)
        .args(["--verify", "--deep", "--strict"])
        .arg(staging)
        .output()?;
    if !verify.status.success() {
        return Err(MacosInstall(format!(
            "the updated app failed code-signature verification: {}",
            output_summary(&verify)
        )));
    }
    let team = team_identifier(staging)?;
    if team == "not set" || team.is_empty() {
        return Err(MacosInstall(
            "the updated app is not signed with a Developer ID".to_owned(),
        ));
    }
    if team != current_team {
        return Err(MacosInstall(format!(
            "the updated app is signed by team {team}, not the running app's team {current_team}"
        )));
    }
    let gatekeeper = Command::new(SPCTL)
        .args(["--assess", "--type", "execute", "--verbose=2"])
        .arg(staging)
        .output()?;
    if !gatekeeper.status.success() {
        return Err(MacosInstall(format!(
            "macOS Gatekeeper rejected the updated app: {}",
            output_summary(&gatekeeper)
        )));
    }
    Ok(())
}

fn team_identifier(app: &Path) -> Result<String, UpdateError> {
    let output = Command::new(CODESIGN)
        .args(["-dv", "--verbose=4"])
        .arg(app)
        .output()?;
    if !output.status.success() {
        return Err(MacosInstall(format!(
            "couldn't read the app's code signature: {}",
            output_summary(&output)
        )));
    }
    let text = String::from_utf8_lossy(&output.stderr);
    parse_team_identifier(&text).ok_or_else(|| {
        MacosInstall(format!(
            "the app's code signature has no signing team: {}",
            output_summary(&output)
        ))
    })
}

fn parse_team_identifier(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        line.strip_prefix("TeamIdentifier=")
            .map(|value| value.trim().to_owned())
    })
}

fn find_app(mount: &Path, preferred: &OsStr) -> Result<PathBuf, UpdateError> {
    let preferred = mount.join(preferred);
    if preferred.is_dir() {
        return Ok(preferred);
    }
    let mut apps = Vec::new();
    for entry in std::fs::read_dir(mount)? {
        let path = entry?.path();
        if path.is_dir()
            && path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
        {
            apps.push(path);
        }
    }
    match apps.len() {
        1 => apps
            .into_iter()
            .next()
            .ok_or_else(|| MacosInstall("the update DMG contains no app bundle".to_owned())),
        0 => Err(MacosInstall(
            "the update DMG contains no app bundle".to_owned(),
        )),
        count => Err(MacosInstall(format!(
            "the update DMG contains {count} app bundles; expected one"
        ))),
    }
}

fn output_summary(output: &Output) -> String {
    let raw = if output.stderr.is_empty() {
        &output.stdout
    } else {
        &output.stderr
    };
    let text = String::from_utf8_lossy(raw);
    let joined = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("; ");
    let summary: String = joined.chars().take(400).collect();
    if summary.is_empty() {
        format!("command failed with {}", output.status)
    } else {
        summary
    }
}

fn is_read_only(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
    )
}

fn nonce() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos())
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Result<Self, UpdateError> {
        let base = std::env::temp_dir();
        let nanos = nonce();
        for attempt in 0..16 {
            let path = base.join(format!(
                "rustmanx-update-{}-{nanos}-{attempt}",
                std::process::id()
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(MacosInstall(
            "could not create a temporary directory for the update".to_owned(),
        ))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Unmounts the update image even when staging or verification fails.
struct MountGuard(PathBuf);

impl Drop for MountGuard {
    fn drop(&mut self) {
        match Command::new(HDUTIL)
            .args(["detach", "-quiet", "-force"])
            .arg(&self.0)
            .status()
        {
            Ok(status) if status.success() => {}
            Ok(status) => log::warn!("could not detach {}: {status}", self.0.display()),
            Err(error) => log::warn!("could not detach {}: {error}", self.0.display()),
        }
    }
}

/// Removes a staged app bundle unless it has been moved into place.
struct Cleanup(Option<PathBuf>);

impl Cleanup {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_app_bundle_ancestor() {
        assert_eq!(
            app_bundle_root(Path::new(
                "/Applications/RustmanX.app/Contents/MacOS/rustmanx"
            )),
            Some(PathBuf::from("/Applications/RustmanX.app"))
        );
        assert_eq!(app_bundle_root(Path::new("/usr/local/bin/rustmanx")), None);
    }

    #[test]
    fn parses_the_signing_team_from_codesign_output() {
        let text = "\
Executable=/Applications/App.app/Contents/MacOS/rustmanx
Identifier=rustmanx
Format=app bundle with Mach-O universal (x86_64 arm64)
Authority=Developer ID Application: Some Name (TEAMID1234)
TeamIdentifier=TEAMID1234
";
        assert_eq!(parse_team_identifier(text), Some("TEAMID1234".to_owned()));
        assert_eq!(parse_team_identifier("Identifier=only"), None);
    }

    #[test]
    fn finds_the_single_app_in_a_mounted_image() {
        let root =
            std::env::temp_dir().join(format!("rustmanx-update-find-app-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Other.app")).unwrap();
        std::fs::create_dir_all(root.join("Preferred.app")).unwrap();
        assert_eq!(
            find_app(&root, OsStr::new("Preferred.app")).unwrap(),
            root.join("Preferred.app")
        );
        assert_eq!(
            find_app(&root, OsStr::new("Missing.app"))
                .unwrap_err()
                .to_string(),
            "macOS update failed: the update DMG contains 2 app bundles; expected one"
        );
        std::fs::remove_dir_all(root.join("Preferred.app")).unwrap();
        std::fs::remove_dir_all(root.join("Other.app")).unwrap();
        assert!(
            find_app(&root, OsStr::new("Missing.app"))
                .unwrap_err()
                .to_string()
                .contains("contains no app bundle")
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
