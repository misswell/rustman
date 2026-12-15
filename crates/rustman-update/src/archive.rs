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
fn replace_running_binary(archive: &[u8]) -> Result<(), UpdateError> {
    let current = std::env::current_exe()?;
    let dir = current.parent().ok_or(UpdateError::NoExeDir)?;
    let tmp = dir.join(".rustmanx-update.tmp");
    extract_binary(archive, &tmp)?;
    verify_binary(&tmp)?;

    let mcp_tmp = dir.join(".rustman-mcp-update.tmp");
    let has_mcp = extract_entry(archive, MCP_BIN_NAME, &mcp_tmp)?;
    let mcp_path = dir.join(MCP_BIN_NAME);
    let mcp_backup = dir.join(".rustman-mcp-backup.tmp");
    if has_mcp {
        verify_binary(&mcp_tmp)?;
        if mcp_path.exists() {
            std::fs::copy(&mcp_path, &mcp_backup)?;
        }
        if let Err(error) = install_sibling(&mcp_tmp, &mcp_path) {
            let _ = std::fs::remove_file(&mcp_tmp);
            if mcp_backup.exists() {
                let _ = std::fs::remove_file(&mcp_path);
                let _ = std::fs::rename(&mcp_backup, &mcp_path);
            }
            return Err(error);
        }
    }
    if let Err(error) = self_replace::self_replace(&tmp) {
        if has_mcp {
            let _ = std::fs::remove_file(&mcp_path);
            if mcp_backup.exists() {
                let _ = std::fs::rename(&mcp_backup, &mcp_path);
            }
        }
        return Err(error.into());
    }
    // The update is in place; a leftover temp file is no reason to fail it.
    if let Err(e) = std::fs::remove_file(&tmp) {
        log::warn!("could not remove {}: {e}", tmp.display());
    }
    let _ = std::fs::remove_file(&mcp_tmp);
    let _ = std::fs::remove_file(&mcp_backup);
    Ok(())
}

fn install_sibling(tmp: &Path, destination: &Path) -> Result<(), UpdateError> {
    #[cfg(target_os = "windows")]
    if destination.exists() {
        std::fs::remove_file(destination)?;
    }
    std::fs::rename(tmp, destination)?;
    Ok(())
}

/// Refuses anything that doesn't start like an ELF, Mach-O or PE binary.
fn verify_binary(path: &Path) -> Result<(), UpdateError> {
    let bytes = std::fs::read(path)?;
    let magic: [u8; 4] = bytes
        .get(..4)
        .and_then(|head| head.try_into().ok())
        .ok_or(UpdateError::TooSmall)?;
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
    use std::os::unix::fs::PermissionsExt;

    let mut tarball = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    for entry in tarball.entries()? {
        let mut entry = entry?;
        // The Linux tarball opens with a `rustmanx/` directory entry, whose
        // file name is also `rustmanx`; the macOS one holds the bare binary.
        let is_binary = entry.header().entry_type().is_file()
            && entry
                .path()
                .is_ok_and(|p| p.file_name() == Some(std::ffi::OsStr::new(wanted)));
        if is_binary {
            let mut file = std::fs::File::create(out)?;
            std::io::copy(&mut entry, &mut file)?;
            std::fs::set_permissions(out, std::fs::Permissions::from_mode(0o755))?;
            return Ok(true);
        }
    }
    Ok(false)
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
    let archive_error = |e: zip::result::ZipError| UpdateError::Archive(e.to_string());
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive)).map_err(archive_error)?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(archive_error)?;
        // Windows file names are case-insensitive and the release packs
        // `RustmanX.exe`, so compare the same way.
        if entry
            .name()
            .rsplit(['/', '\\'])
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case(wanted))
        {
            let mut file = std::fs::File::create(out)?;
            std::io::copy(&mut entry, &mut file)?;
            return Ok(true);
        }
    }
    Ok(false)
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

    /// Laid out the way release.yml packs Linux builds: the `rustman/`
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
