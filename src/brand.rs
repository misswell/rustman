//! The product's identity: the name users see, its platform ids, and where it
//! keeps its data.
//!
//! RustmanX is a fork that lives *beside* Rustman rather than on top of it.
//! The two install under different bundle ids and different executable names,
//! so both can be on one machine, launched independently, updated
//! independently, and they deliberately share one data directory: the same
//! SQLite workspace, session and collection git trees. Only one of them
//! writes at a time — whichever holds `rustman.lock` — and the other opens
//! read-only and says so, so neither can damage the other's data.
//!
//! The file names inside that directory (`rustman.db`, `rustman.lock`, the
//! `collections/` trees) are the interop contract with Rustman and must stay
//! as they are.

/// The name users see: window title, title bar, About, prose.
pub const NAME: &str = "RustmanX";

/// Reverse-DNS application id, and the basename of the installed `.desktop`
/// file (`packaging/linux/io.github.misswell.rustmanx.desktop`).
///
/// It differs from Rustman's (`io.github.animeshchaudhri.rustman`) on
/// purpose: the two installs get their own Launch Services / app-menu
/// entry, icon and window group instead of fighting over one. On Wayland
/// this id is also the *only* way a window gets an icon — compositors match
/// it against an installed `.desktop` file — so it has to be set and has to
/// match the file name shipped beside the binary.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))] // the window id is a Linux-only argument
pub const ID: &str = "io.github.misswell.rustmanx";

/// Directory under the platform data dir. **Shared with Rustman on
/// purpose**: one database, one session, one git working tree, so switching
/// between the two apps shows the same workspace.
pub const DATA_DIR: &str = "rustman";

/// This build's log, next to the shared database. Its own file because two
/// processes appending to one log would interleave their lines.
pub const LOG_FILE: &str = "rustmanx.log";

/// The update channel and the links in About — this fork's repository, never
/// upstream's. The updater reads the same slug from
/// `rustman_update::release` (`DEFAULT_REPO`, overridable with
/// `RUSTMANX_UPDATE_REPO=owner/repo`); the two must name one repository.
pub const REPOSITORY_URL: &str = "https://github.com/misswell/rustman";
pub const ISSUES_URL: &str = "https://github.com/misswell/rustman/issues";

#[cfg(test)]
mod tests {
    use super::*;

    /// Sharing the data directory is the point; a rename here would silently
    /// fork the database into a second, empty one.
    #[test]
    fn the_data_directory_is_rustmans_own() {
        assert_eq!(DATA_DIR, "rustman");
    }

    #[test]
    fn install_identity_differs_from_rustmans() {
        assert!(
            !ID.contains("animeshchaudhri"),
            "own launch services entry: {ID}"
        );
        assert_ne!(LOG_FILE, "rustman.log");
    }

    #[test]
    fn the_links_point_at_this_fork_not_upstream() {
        assert!(
            !REPOSITORY_URL.contains("rust-man-org"),
            "never upstream's releases: {REPOSITORY_URL}"
        );
        assert!(ISSUES_URL.starts_with(REPOSITORY_URL));
    }
}
