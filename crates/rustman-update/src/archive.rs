use std::fs::OpenOptions;
use std::io::{Read as _, Write as _};
use std::path::Path;

use crate::error::UpdateError;

/// The executable inside a release archive: this fork's own name, so a
/// self-update can never replace Rustman's binary with ours or the other way
/// round. The MCP server keeps its name: it speaks the same protocol and
/// serves the same shared data directory, so the two channels' copies are
/// interchangeable.
#[cfg(not(target_os = "windows"))]
const BIN_NAME: &str = "rustmanx";
#[cfg(target_os = "windows")]
const BIN_NAME: &str = "rustmanx.exe";
#[cfg(not(target_os = "windows"))]
const MCP_BIN_NAME: &str = "rustman-mcp";
#[cfg(target_os = "windows")]
const MCP_BIN_NAME: &str = "rustman-mcp.exe";

/// The most a release binary may expand to once decompressed. A release
/// binary is around 30 MB; the archive download is already capped at the same
/// size, so anything past it is a decompression bomb.
const MAX_BINARY_BYTES: u64 = 256 * 1024 * 1024;

/// Installs the downloaded release archive. Inside a signed macOS `.app`
/// bundle the archive is the release DMG and the whole bundle is replaced;
/// elsewhere the binary and MCP server are swapped in place.
pub(crate) fn install(archive: &[u8]) -> Result<(), UpdateError> {
    #[cfg(target_os = "macos")]
    {
        let current = std::env::current_exe()?;
        if let Some(bundle) = crate::macos::app_bundle_root(&current) {
            return crate::macos::install_app_bundle(archive, &bundle);
        }
    }
    replace_running_binary(archive)
}

/// Unpacks the binary from a downloaded archive and swaps it in for the
/// running executable. Blocking: decompression and file I/O.
pub(crate) fn replace_running_binary(archive: &[u8]) -> Result<(), UpdateError> {
    let current = std::env::current_exe()?;
    let dir = current.parent().ok_or(UpdateError::NoExeDir)?;
    let tmp = dir.join(".rustmanx-update.tmp");
    let mcp_tmp = dir.join(".rustman-mcp-update.tmp");
    let mcp_path = dir.join(MCP_BIN_NAME);
    let mcp_backup = dir.join(".rustman-mcp-backup.tmp");

    let mut installed_mcp = false;
    let result: Result<(), UpdateError> = (|| {
        extract_binary(archive, &tmp)?;
        verify_binary(&tmp)?;

        let has_mcp = extract_entry(archive, MCP_BIN_NAME, &mcp_tmp)?;
        if has_mcp {
            verify_binary(&mcp_tmp)?;
            if mcp_path.exists() {
                // Unlink any leftover backup first: remove_file removes a
                // symlink itself rather than writing through it.
                let _ = std::fs::remove_file(&mcp_backup);
                let mut backup = create_temp(&mcp_backup)?;
                std::io::copy(&mut std::fs::File::open(&mcp_path)?, &mut backup)?;
                backup.flush()?;
            }
            if let Err(error) = install_sibling(&mcp_tmp, &mcp_path) {
                let _ = std::fs::remove_file(&mcp_tmp);
                if mcp_backup.exists() {
                    let _ = std::fs::remove_file(&mcp_path);
                    let _ = std::fs::rename(&mcp_backup, &mcp_path);
                }
                return Err(error);
            }
            installed_mcp = true;
        }
        if let Err(error) = self_replace::self_replace(&tmp) {
            if installed_mcp {
                let _ = std::fs::remove_file(&mcp_path);
                if mcp_backup.exists() {
                    let _ = std::fs::rename(&mcp_backup, &mcp_path);
                }
            }
            return Err(error.into());
        }
        Ok(())
    })();

    if result.is_ok() {
        // The update is in place; a leftover temp file is no reason to fail it.
        remove_temp(&tmp, true);
        let _ = std::fs::remove_file(&mcp_tmp);
        let _ = std::fs::remove_file(&mcp_backup);
    } else {
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&mcp_tmp);
    }
    result
}

fn install_sibling(tmp: &Path, destination: &Path) -> Result<(), UpdateError> {
    #[cfg(target_os = "windows")]
    if destination.exists() {
        std::fs::remove_file(destination)?;
    }
    std::fs::rename(tmp, destination)?;
    Ok(())
}

/// Writes a downloaded `AppImage` over the `AppImage` file the app is running
/// from. Renaming over it leaves the running mount's inode alone; the next
/// launch runs the new file.
pub(crate) fn replace_appimage(appimage: &[u8]) -> Result<(), UpdateError> {
    let path = std::env::var_os("APPIMAGE")
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from)
        .ok_or(UpdateError::NotInAppImage)?;
    replace_appimage_at(&path, appimage)
}

fn replace_appimage_at(path: &Path, appimage: &[u8]) -> Result<(), UpdateError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or(UpdateError::NoAppImageDir)?;
    let tmp = parent.join(".rustman-appimage-update.tmp");
    let result: Result<(), UpdateError> = (|| {
        let mut file = create_temp(&tmp)?;
        file.write_all(appimage)?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        }
        verify_binary(&tmp)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Removes a temp file, warning only when an update otherwise succeeded and
/// the leftover could matter. Not finding it is normal: `self_replace` moves
/// the binary into place on some platforms.
fn remove_temp(tmp: &Path, succeeded: bool) {
    if let Err(e) = std::fs::remove_file(tmp)
        && e.kind() != std::io::ErrorKind::NotFound
        && succeeded
    {
        log::warn!("could not remove {}: {e}", tmp.display());
    }
}

/// Creates a fresh temp file, refusing to follow or replace whatever is
/// already at `path`. A leftover from a killed update is unlinked (a symlink
/// is removed, never followed) and creation tried once more.
fn create_temp(path: &Path) -> std::io::Result<std::fs::File> {
    match open_exclusive(path) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = std::fs::remove_file(path);
            open_exclusive(path)
        }
        other => other,
    }
}

fn open_exclusive(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o700);
    }
    options.open(path)
}

/// Refuses anything that doesn't start like an ELF, Mach-O or PE binary.
/// Reads only the four magic bytes; the file can be hundreds of megabytes.
fn verify_binary(path: &Path) -> Result<(), UpdateError> {
    let mut file = std::fs::File::open(path)?;
    let mut magic = [0u8; 4];
    match file.read_exact(&mut magic) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
            return Err(UpdateError::TooSmall);
        }
        Err(e) => return Err(e.into()),
    }
    match magic {
        [0x7f, b'E', b'L', b'F']
        | [0xcf, 0xfa, 0xed, 0xfe]
        | [0xca, 0xfe, 0xba, 0xbe]
        | [0xbe, 0xba, 0xfe, 0xca]
        | [b'M', b'Z', _, _] => Ok(()),
        other => Err(UpdateError::NotABinary(other)),
    }
}

#[cfg(not(target_os = "windows"))]
fn extract_binary(archive: &[u8], out: &Path) -> Result<(), UpdateError> {
    if extract_entry(archive, BIN_NAME, out)? {
        Ok(())
    } else {
        Err(UpdateError::NotInArchive(BIN_NAME))
    }
}

#[cfg(not(target_os = "windows"))]
fn extract_entry(archive: &[u8], wanted: &str, out: &Path) -> Result<bool, UpdateError> {
    extract_entry_capped(archive, wanted, out, MAX_BINARY_BYTES)
}

#[cfg(not(target_os = "windows"))]
fn extract_entry_capped(
    archive: &[u8],
    wanted: &str,
    out: &Path,
    limit: u64,
) -> Result<bool, UpdateError> {
    use std::os::unix::fs::PermissionsExt;

    let result: Result<bool, UpdateError> = (|| {
        let mut tarball = tar::Archive::new(flate2::read::GzDecoder::new(archive));
        for entry in tarball.entries()? {
            let entry = entry?;
            // The Linux tarball opens with a `rustmanx/` directory entry, whose
            // file name is also `rustmanx`; the macOS one holds the bare binary.
            let is_binary = entry.header().entry_type().is_file()
                && entry
                    .path()
                    .is_ok_and(|p| p.file_name() == Some(std::ffi::OsStr::new(wanted)));
            if !is_binary {
                continue;
            }
            let declared = entry.header().size()?;
            if declared > limit {
                return Err(UpdateError::ExtractedTooLarge(declared));
            }
            let mut file = create_temp(out)?;
            let copied = std::io::copy(&mut entry.take(limit.saturating_add(1)), &mut file)?;
            if copied > limit {
                return Err(UpdateError::ExtractedTooLarge(copied));
            }
            file.flush()?;
            drop(file);
            std::fs::set_permissions(out, std::fs::Permissions::from_mode(0o755))?;
            return Ok(true);
        }
        Ok(false)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(out);
    }
    result
}

#[cfg(target_os = "windows")]
fn extract_binary(archive: &[u8], out: &Path) -> Result<(), UpdateError> {
    if extract_entry(archive, BIN_NAME, out)? {
        Ok(())
    } else {
        Err(UpdateError::NotInArchive(BIN_NAME))
    }
}

#[cfg(target_os = "windows")]
fn extract_entry(archive: &[u8], wanted: &str, out: &Path) -> Result<bool, UpdateError> {
    extract_entry_capped(archive, wanted, out, MAX_BINARY_BYTES)
}

#[cfg(target_os = "windows")]
fn extract_entry_capped(
    archive: &[u8],
    wanted: &str,
    out: &Path,
    limit: u64,
) -> Result<bool, UpdateError> {
    let archive_error = |e: zip::result::ZipError| UpdateError::Archive(e.to_string());
    let result: Result<bool, UpdateError> = (|| {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive)).map_err(archive_error)?;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(archive_error)?;
            // Windows file names are case-insensitive and the release packs
            // `RustmanX.exe`, so compare the same way.
            if !entry
                .name()
                .rsplit(['/', '\\'])
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case(wanted))
            {
                continue;
            }
            let declared = entry.size();
            if declared > limit {
                return Err(UpdateError::ExtractedTooLarge(declared));
            }
            let mut file = create_temp(out)?;
            let copied = std::io::copy(&mut entry.take(limit.saturating_add(1)), &mut file)?;
            if copied > limit {
                return Err(UpdateError::ExtractedTooLarge(copied));
            }
            file.flush()?;
            drop(file);
            return Ok(true);
        }
        Ok(false)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(out);
    }
    result
}

#[cfg(all(test, not(target_os = "windows")))]
mod tests {
    use std::io::Write;

    use super::*;

    fn tarball(name: &str, content: &[u8]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append_data(&mut header, name, content).unwrap();
        let tar = builder.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar).unwrap();
        gz.finish().unwrap()
    }

    /// A file path of the test's own under the temp dir, removed on drop so a
    /// failing test leaves nothing behind.
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            Self(
                std::env::temp_dir().join(format!("rustmanx-update-{name}-{}", std::process::id())),
            )
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn the_binary_is_found_anywhere_in_the_tarball() {
        let out = Scratch::new("found");
        let archive = tarball("rustmanx/rustmanx", b"\x7fELF and the rest");
        extract_binary(&archive, &out.0).unwrap();
        verify_binary(&out.0).unwrap();
        assert_eq!(std::fs::read(&out.0).unwrap(), b"\x7fELF and the rest");
    }

    /// Laid out the way release.yml packs Linux builds: the `rustmanx/`
    /// directory entry first, then the binary inside it.
    #[test]
    fn the_binary_is_found_after_its_directory_entry() {
        let mut builder = tar::Builder::new(Vec::new());
        let mut dir = tar::Header::new_gnu();
        dir.set_entry_type(tar::EntryType::Directory);
        dir.set_size(0);
        dir.set_mode(0o755);
        builder
            .append_data(&mut dir, "rustmanx/", std::io::empty())
            .unwrap();
        let binary = b"\x7fELF and the rest";
        let mut file = tar::Header::new_gnu();
        file.set_size(binary.len() as u64);
        file.set_mode(0o755);
        builder
            .append_data(&mut file, "rustmanx/rustmanx", &binary[..])
            .unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&builder.into_inner().unwrap()).unwrap();

        let out = Scratch::new("after-dir");
        extract_binary(&gz.finish().unwrap(), &out.0).unwrap();
        assert_eq!(std::fs::read(&out.0).unwrap(), binary);
    }

    #[test]
    fn an_archive_without_the_binary_is_an_error() {
        let out = Scratch::new("missing");
        let err = extract_binary(&tarball("rustmanx/README", b"hi"), &out.0).unwrap_err();
        assert_eq!(err.to_string(), "'rustmanx' not found in archive");
    }

    #[test]
    fn a_binary_past_the_extraction_limit_is_refused_and_leaves_no_temp_file() {
        let out = Scratch::new("too-big");
        let archive = tarball("rustmanx/rustmanx", b"\x7fELF and the rest");
        let err = extract_entry_capped(&archive, BIN_NAME, &out.0, 8).unwrap_err();
        assert!(matches!(err, UpdateError::ExtractedTooLarge(_)), "{err}");
        assert!(!out.0.exists());
    }

    #[test]
    fn the_mcp_binary_is_extracted_from_the_same_archive() {
        let mut builder = tar::Builder::new(Vec::new());
        for (name, bytes) in [
            ("rustmanx/rustmanx", &b"\x7fELF app"[..]),
            ("rustmanx/rustman-mcp", &b"\x7fELF mcp"[..]),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, name, bytes).unwrap();
        }
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&builder.into_inner().unwrap()).unwrap();

        let out = Scratch::new("mcp-found");
        assert!(
            extract_entry(&gz.finish().unwrap(), MCP_BIN_NAME, &out.0).unwrap(),
            "the MCP binary is present"
        );
        assert_eq!(std::fs::read(&out.0).unwrap(), b"\x7fELF mcp");
    }

    #[test]
    fn an_older_archive_without_mcp_is_still_installable() {
        let out = Scratch::new("mcp-absent");
        assert!(
            !extract_entry(
                &tarball("rustmanx/rustmanx", b"\x7fELF app"),
                MCP_BIN_NAME,
                &out.0
            )
            .unwrap()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_signed_app_bundle_is_recognized_by_its_path() {
        assert_eq!(
            crate::macos::app_bundle_root(Path::new(
                "/Applications/RustmanX.app/Contents/MacOS/rustmanx"
            )),
            Some(Path::new("/Applications/RustmanX.app").to_path_buf())
        );
        assert_eq!(
            crate::macos::app_bundle_root(Path::new("/usr/local/bin/rustmanx")),
            None
        );
    }

    #[test]
    fn the_sibling_binary_is_replaced_atomically() {
        let source = Scratch::new("mcp-source");
        let destination = Scratch::new("mcp-destination");
        std::fs::write(&source.0, b"new").unwrap();
        std::fs::write(&destination.0, b"old").unwrap();
        install_sibling(&source.0, &destination.0).unwrap();
        assert_eq!(std::fs::read(&destination.0).unwrap(), b"new");
        assert!(!source.0.exists());
    }

    /// A directory of the test's own under the temp dir, removed on drop.
    struct ScratchDir(std::path::PathBuf);

    impl ScratchDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("rustmanx-update-dir-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn an_appimage_replaces_the_file_and_stays_executable() {
        use std::os::unix::fs::PermissionsExt;

        let dir = ScratchDir::new("appimage");
        let path = dir.0.join("RustmanX-linux-x86_64.AppImage");
        std::fs::write(&path, b"old appimage").unwrap();

        replace_appimage_at(&path, b"\x7fELFnew appimage").unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"\x7fELFnew appimage");
        assert_ne!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o111,
            0
        );
        assert!(!dir.0.join(".rustman-appimage-update.tmp").exists());
    }

    #[test]
    fn a_non_elf_appimage_is_refused_and_leaves_the_old_file() {
        let dir = ScratchDir::new("appimage-bad");
        let path = dir.0.join("RustmanX-linux-x86_64.AppImage");
        std::fs::write(&path, b"old appimage").unwrap();

        let err = replace_appimage_at(&path, b"<html>").unwrap_err();

        assert!(matches!(err, UpdateError::NotABinary(_)));
        assert_eq!(std::fs::read(&path).unwrap(), b"old appimage");
        assert!(!dir.0.join(".rustman-appimage-update.tmp").exists());
    }

    #[test]
    fn a_leftover_temp_symlink_is_not_followed() {
        let dir = ScratchDir::new("appimage-symlink");
        let path = dir.0.join("RustmanX-linux-x86_64.AppImage");
        let victim = dir.0.join("victim");
        std::fs::write(&path, b"old appimage").unwrap();
        std::fs::write(&victim, b"untouched").unwrap();
        std::os::unix::fs::symlink(&victim, dir.0.join(".rustman-appimage-update.tmp")).unwrap();

        replace_appimage_at(&path, b"\x7fELFnew appimage").unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"\x7fELFnew appimage");
        assert_eq!(std::fs::read(&victim).unwrap(), b"untouched");
    }

    #[test]
    fn non_binaries_are_refused() {
        let out = Scratch::new("refused");
        std::fs::write(&out.0, b"<html>").unwrap();
        assert!(matches!(
            verify_binary(&out.0),
            Err(UpdateError::NotABinary(_))
        ));
        std::fs::write(&out.0, b"MZ").unwrap();
        assert!(matches!(verify_binary(&out.0), Err(UpdateError::TooSmall)));
    }
}
