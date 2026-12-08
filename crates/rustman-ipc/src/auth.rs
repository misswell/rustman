//! A per-run token, kept next to the database and readable only by its owner.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub(crate) const TOKEN_FILE: &str = "ipc.token";

pub fn token_path(data_dir: &Path) -> PathBuf {
    data_dir.join(TOKEN_FILE)
}

/// The token already in `data_dir`, or a fresh one written there.
pub fn load_or_create_token(data_dir: &Path) -> io::Result<String> {
    let path = token_path(data_dir);
    if let Ok(token) = read_token(data_dir) {
        return Ok(token);
    }
    let token = new_token();
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&path)?;
    file.write_all(token.as_bytes())?;
    file.flush()?;
    Ok(token)
}

/// The token in `data_dir`; an error when the GUI hasn't written one.
pub fn read_token(data_dir: &Path) -> io::Result<String> {
    let token = fs::read_to_string(token_path(data_dir))?;
    let token = token.trim().to_owned();
    if token.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the IPC token file is empty",
        ));
    }
    Ok(token)
}

/// 256 bits from two v4 UUIDs, hex.
fn new_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

/// Compares without early exit, so timing says nothing about the prefix.
pub fn constant_time_eq(left: &str, right: &str) -> bool {
    let (left, right) = (left.as_bytes(), right.as_bytes());
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use rustman_testkit::TempDir;

    use super::*;

    #[test]
    fn the_token_is_stable_and_private() {
        let dir = TempDir::new("ipc-token");
        let first = load_or_create_token(dir.path()).unwrap();
        assert_eq!(first, load_or_create_token(dir.path()).unwrap());
        assert_eq!(first.len(), 64);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(token_path(dir.path()))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn comparison_is_exact() {
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "ab"));
    }
}
