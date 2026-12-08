//! Where the socket lives, per platform, and how it stays private.

use std::path::{Path, PathBuf};

/// The address the GUI listens on and MCP connects to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    data_dir: PathBuf,
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(windows)]
    name: String,
}

impl Endpoint {
    /// `data_dir`'s endpoint. A Unix path too long for `sun_path` moves to a
    /// private dir under the temp dir, named from the data dir so both
    /// processes agree without a registry.
    pub fn for_data_dir(data_dir: &Path) -> Self {
        #[cfg(unix)]
        {
            const SAFE: usize = 90;
            let direct = data_dir.join("rustman.sock");
            let path = if direct.as_os_str().len() <= SAFE {
                direct
            } else {
                let hash = fnv1a(data_dir.as_os_str().to_string_lossy().as_bytes());
                std::env::temp_dir()
                    .join(format!("rustman-ipc-{hash:016x}"))
                    .join("rustman.sock")
            };
            Self {
                data_dir: data_dir.to_path_buf(),
                path,
            }
        }
        #[cfg(windows)]
        {
            let hash = fnv1a(data_dir.as_os_str().to_string_lossy().as_bytes());
            Self {
                data_dir: data_dir.to_path_buf(),
                name: format!(r"\\.\pipe\rustman-{hash:016x}"),
            }
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    #[cfg(unix)]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(windows)]
    pub fn pipe_name(&self) -> &str {
        &self.name
    }

    pub fn describe(&self) -> String {
        #[cfg(unix)]
        {
            self.path.display().to_string()
        }
        #[cfg(windows)]
        {
            self.name.clone()
        }
    }

    /// Creates the socket's parent with owner-only permissions (Unix).
    pub(crate) fn prepare(&self) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent)?;
                std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
            }
        }
        Ok(())
    }
}

/// FNV-1a, so the temp-dir fallback is identical in both processes.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_data_dirs_still_name_a_short_socket() {
        let deep = Path::new("/tmp").join("x".repeat(120));
        let endpoint = Endpoint::for_data_dir(&deep);
        assert!(endpoint.describe().len() < 104, "{}", endpoint.describe());
        assert_eq!(endpoint, Endpoint::for_data_dir(&deep));
    }
}
