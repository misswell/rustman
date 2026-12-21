use std::time::Duration;

use reqwest::header::{ACCEPT, LOCATION};
use reqwest::redirect::Policy;
use reqwest::{Client, ClientBuilder, Response, StatusCode, Url};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::archive;
use crate::error::UpdateError;
use crate::proxy;
use crate::{Asset, Progress, UPDATE_REPO, UpdateInfo};

/// The archive type the updater installs. The macOS release also uploads a
/// DMG whose name holds the same platform token, so the name alone can't
/// pick the right asset. A Linux build running from an `AppImage` replaces
/// the `AppImage` file instead (`APPIMAGE` is set by the `AppImage` runtime).
#[cfg(target_os = "macos")]
fn asset_extension() -> &'static str {
    if crate::running_app_bundle().is_some() {
        ".dmg"
    } else {
        ".tar.gz"
    }
}

#[cfg(not(target_os = "macos"))]
fn asset_extension() -> &'static str {
    if cfg!(target_os = "windows") {
        ".zip"
    } else if cfg!(target_os = "linux") && running_as_appimage() {
        ".AppImage"
    } else {
        ".tar.gz"
    }
}

#[cfg(not(target_os = "macos"))]
fn running_as_appimage() -> bool {
    std::env::var_os("APPIMAGE").is_some_and(|path| !path.is_empty())
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize, Debug)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

/// The checksum list the release workflow uploads, in `sha256sum` format.
const CHECKSUMS_ASSET: &str = "SHA256SUMS";

/// Only GitHub can direct a release download to storage. These hosts
/// cannot be supplied as the original URL in release metadata.
const STORAGE_HOSTS: &[&str] = &[
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// Larger than any release archive; a download past it is refused.
const MAX_ARCHIVE_BYTES: usize = 256 * 1024 * 1024;
const MAX_CHECKSUMS_BYTES: usize = 64 * 1024;
const MAX_REDIRECTS: usize = 10;
const HEX: &[u8; 16] = b"0123456789abcdef";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);
const READ_TIMEOUT: Duration = Duration::from_secs(20);
const STALL_TIMEOUT: Duration = Duration::from_secs(15);

/// An API token for this channel's repository, sent to the GitHub API only,
/// and only when set here rather than picked up from a CI-style
/// `GITHUB_TOKEN`.
const TOKEN_VAR: &str = "RUSTMANX_GITHUB_TOKEN";

fn releases_api() -> String {
    format!("https://api.github.com/repos/{UPDATE_REPO}/releases?per_page=30")
}

pub(crate) async fn check(current: &str) -> Result<Option<UpdateInfo>, UpdateError> {
    let target = asset_target()?;
    let release = newest_release(fetch_releases(current).await?).ok_or(UpdateError::NoRelease)?;
    let latest = latest_version(&release);
    if !version_gt(&latest, current) {
        return Ok(None);
    }
    let asset = release_asset(&release, target, asset_extension())?;
    Ok(Some(UpdateInfo {
        version: latest,
        current: current.to_owned(),
        asset,
    }))
}

fn release_asset(
    release: &GhRelease,
    target: &'static str,
    extension: &'static str,
) -> Result<Asset, UpdateError> {
    let tag = &release.tag_name;
    // Treat the tag as one literal path segment. Never let it supply URL
    // syntax, encoded separators, or a parent-directory reference.
    let version = tag.strip_prefix('v').unwrap_or(tag);
    if !version.as_bytes().first().is_some_and(u8::is_ascii_digit)
        || !version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    {
        return Err(UpdateError::Untrusted);
    }
    let archive = pick_asset(&release.assets, version, target, extension)?;
    let checksums = release
        .assets
        .iter()
        .find(|a| a.name == CHECKSUMS_ASSET)
        .ok_or_else(|| UpdateError::MissingChecksums(version.to_owned()))?;
    // Both file names have already been matched exactly against local names.
    let canonical = |asset: &GhAsset| {
        let url = format!(
            "https://github.com/{UPDATE_REPO}/releases/download/{tag}/{}",
            asset.name
        );
        if asset.browser_download_url != url {
            return Err(UpdateError::Untrusted);
        }
        Ok(url)
    };
    Ok(Asset {
        name: archive.name.clone(),
        url: canonical(archive)?,
        checksums: canonical(checksums)?,
    })
}

/// Install only the release the user accepted, after verifying its archive.
pub(crate) async fn install(
    update: &UpdateInfo,
    current: &str,
    progress: &impl Fn(Progress),
) -> Result<String, UpdateError> {
    if !version_gt(&update.version, current) {
        return Err(UpdateError::NotNewer {
            version: update.version.clone(),
            current: current.to_owned(),
        });
    }
    let client = client(current)?;
    let asset = &update.asset;
    let checksums = download(
        &client,
        &asset.checksums,
        MAX_CHECKSUMS_BYTES,
        &mut |_, _| {},
    )
    .await?;
    let expected = checksum(&asset.name, &checksums)?;
    let archive = download(
        &client,
        &asset.url,
        MAX_ARCHIVE_BYTES,
        &mut |received, total| {
            progress(Progress { received, total });
        },
    )
    .await?;
    verify(&archive, &asset.name, expected)?;
    let appimage = asset.name.ends_with(".AppImage");
    tokio::task::spawn_blocking(move || {
        if appimage {
            archive::replace_appimage(&archive)
        } else {
            archive::install(&archive)
        }
    })
    .await??;
    Ok(update.version.clone())
}

fn latest_version(release: &GhRelease) -> String {
    release.tag_name.trim_start_matches('v').to_owned()
}

/// The asset token for this platform and CPU, or why there is none.
fn asset_target() -> Result<&'static str, UpdateError> {
    #[cfg(target_os = "macos")]
    {
        Ok("macos-universal")
    }
    #[cfg(target_os = "linux")]
    {
        match std::env::consts::ARCH {
            "x86_64" => Ok("linux-x86_64"),
            "aarch64" => Ok("linux-aarch64"),
            arch => Err(UpdateError::Unsupported(format!(
                "no Linux release builds for the '{arch}' architecture — build from source instead"
            ))),
        }
    }
    #[cfg(target_os = "windows")]
    {
        match std::env::consts::ARCH {
            "x86_64" => Ok("windows-x86_64"),
            "aarch64" => Ok("windows-aarch64"),
            arch => Err(UpdateError::Unsupported(format!(
                "no Windows release builds for the '{arch}' architecture — build from source instead"
            ))),
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        Err(UpdateError::Unsupported(
            "self-update is not supported on this platform".to_owned(),
        ))
    }
}

/// Never follow redirects automatically. Only downloads may redirect, and
/// each hop needs a fresh check before a request goes out.
fn client_builder(current: &str) -> ClientBuilder {
    Client::builder()
        .user_agent(format!("rustmanx/{current}"))
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .https_only(true)
        .redirect(Policy::none())
}

fn client(current: &str) -> Result<Client, UpdateError> {
    let mut builder = client_builder(current);
    if let Some(proxy) = proxy::configured()? {
        builder = builder.proxy(proxy);
    }
    Ok(builder.build()?)
}

async fn fetch_releases(current: &str) -> Result<Vec<GhRelease>, UpdateError> {
    let mut request = client(current)?
        .get(releases_api())
        .header(ACCEPT, "application/vnd.github+json");
    // Never attach API credentials to the client or follow an API redirect.
    if let Ok(token) = std::env::var(TOKEN_VAR) {
        request = request.bearer_auth(token);
    }
    let response = require_ok(request.send().await?)?;
    Ok(response.json().await?)
}

fn require_ok(response: Response) -> Result<Response, UpdateError> {
    let response = response.error_for_status()?;
    match response.status() {
        StatusCode::OK => Ok(response),
        status => Err(UpdateError::UnexpectedStatus(status)),
    }
}

/// The highest published version, including pre-releases. GitHub's
/// `/releases/latest` deliberately excludes pre-releases, which made every
/// beta invisible to the app that was supposed to test it.
fn newest_release(releases: Vec<GhRelease>) -> Option<GhRelease> {
    releases
        .into_iter()
        .filter(|release| !release.draft)
        .max_by_key(|release| parse_version(&latest_version(release)))
}

fn storage_redirect(location: &str) -> Result<Url, UpdateError> {
    let url = Url::parse(location).map_err(|_| UpdateError::Untrusted)?;
    if url.scheme() != "https"
        || !url
            .host_str()
            .is_some_and(|host| STORAGE_HOSTS.contains(&host))
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(UpdateError::Untrusted);
    }
    Ok(url)
}

async fn download_response(client: &Client, url: &str) -> Result<Response, UpdateError> {
    let mut response = client.get(url).send().await?;
    for _ in 0..MAX_REDIRECTS {
        if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            break;
        }
        let location = response
            .headers()
            .get(LOCATION)
            .and_then(|value| value.to_str().ok())
            .ok_or(UpdateError::Untrusted)?;
        let next = storage_redirect(location)?;
        response = client.get(next).send().await?;
    }
    require_ok(response)
}

/// Check both the declared length and the bytes actually received, including
/// responses sent without a `Content-Length`.
async fn download(
    client: &Client,
    url: &str,
    limit: usize,
    on_chunk: &mut impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, UpdateError> {
    let mut response = download_response(client, url).await?;
    let expected = response
        .content_length()
        .map_or(0, |n| usize::try_from(n).unwrap_or(usize::MAX));
    if expected > limit {
        return Err(UpdateError::TooLarge(limit));
    }
    let mut body = Vec::with_capacity(expected);
    let total = (expected > 0).then_some(expected as u64);
    loop {
        let chunk = tokio::time::timeout(STALL_TIMEOUT, response.chunk())
            .await
            .map_err(|_| UpdateError::Stalled)??;
        let Some(chunk) = chunk else {
            break;
        };
        if body.len() + chunk.len() > limit {
            return Err(UpdateError::TooLarge(limit));
        }
        body.extend_from_slice(&chunk);
        on_chunk(body.len() as u64, total);
    }
    Ok(body)
}

/// Resolve exactly one sha256sum entry before starting the larger transfer.
fn checksum<'a>(name: &str, checksums: &'a [u8]) -> Result<&'a str, UpdateError> {
    let checksums = std::str::from_utf8(checksums).map_err(|_| UpdateError::BadChecksums)?;
    let mut matches = checksums.lines().filter_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        let file = file.trim_start();
        (file.strip_prefix('*').unwrap_or(file) == name).then_some(hash)
    });
    let hash = matches
        .next()
        .ok_or_else(|| UpdateError::NoChecksum(name.to_owned()))?;
    if matches.next().is_some() || hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(UpdateError::BadChecksums);
    }
    Ok(hash)
}

fn verify(archive: &[u8], name: &str, expected: &str) -> Result<(), UpdateError> {
    let actual: String = Sha256::digest(archive)
        .iter()
        .flat_map(|byte| [HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 0xf)]])
        .map(char::from)
        .collect();
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(UpdateError::ChecksumMismatch(name.to_owned()))
    }
}

/// Require the exact archive name emitted by the release workflow.
fn pick_asset<'a>(
    assets: &'a [GhAsset],
    release: &str,
    target: &'static str,
    extension: &'static str,
) -> Result<&'a GhAsset, UpdateError> {
    let name = format!("RustmanX-{target}{extension}");
    assets
        .iter()
        .find(|a| a.name == name)
        .ok_or_else(|| UpdateError::NoAsset {
            release: release.to_owned(),
            target,
            extension,
        })
}

/// Whether version `a` is newer than `b`. Release order for one core
/// version is: development previews, then betas, then release candidates,
/// then the release itself, then date-stamped fork builds, newest day first —
/// `0.4.1-dev.7 < 0.4.1-beta.1 < 0.4.1-beta.2 < 0.4.1-rc.1 < 0.4.1
/// < 0.4.1-fork.20261209 < 0.4.1-fork.20261210`.
///
/// The fork builds matter here: this channel cuts `v<version>-fork.<day>`
/// tags, which share the core version of the upstream release they were
/// built from, so ignoring the suffix would mean never offering an update.
fn version_gt(a: &str, b: &str) -> bool {
    parse_version(a) > parse_version(b)
}

fn parse_version(v: &str) -> (u64, u64, u64, i64) {
    let core = v.split(['-', '+']).next().unwrap_or(v);
    let mut parts = core.split('.').map(|x| x.trim().parse().unwrap_or(0));
    let mut next = || parts.next().unwrap_or(0);
    let suffix = v.split_once('-').map_or("", |(_, suffix)| suffix);
    (next(), next(), next(), build_rank(suffix))
}

/// Where a build sits among builds of the same core version: `0` is the
/// release, `fork.<YYYYMMDD>[.<n>]` sorts after it by day, prerelease stages
/// sort before it, and the numeric suffix orders `beta.1 < beta.2`.
fn build_rank(suffix: &str) -> i64 {
    const STAGE_SCALE: i64 = 1_000_000_000;

    if suffix.is_empty() {
        return 0;
    }
    if let Some(rest) = suffix.strip_prefix("fork.") {
        let mut parts = rest.split('.');
        let day = parts
            .next()
            .and_then(|d| d.parse::<i64>().ok())
            .unwrap_or(0);
        let nth = parts
            .next()
            .and_then(|n| n.parse::<i64>().ok())
            .unwrap_or(0);
        return day.saturating_mul(1_000).saturating_add(nth);
    }

    let mut parts = suffix.split('.');
    let stage = parts.next().unwrap_or_default();
    let stage_rank: i64 = match stage {
        "dev" => -5,
        "alpha" => -4,
        "beta" => -3,
        "rc" => -2,
        _ => -6,
    };
    let nth = parts
        .next()
        .and_then(|n| n.parse::<i64>().ok())
        .unwrap_or(0);
    stage_rank.saturating_mul(STAGE_SCALE).saturating_add(nth)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare() {
        assert!(version_gt("0.4.0", "0.3.2"));
        assert!(version_gt("1.0.0", "0.9.9"));
        assert!(version_gt("0.3.10", "0.3.2"));
        assert!(!version_gt("0.3.2", "0.3.2"));
        assert!(!version_gt("0.3.1", "0.3.2"));
        assert!(!version_gt("0.3.2-dev.5", "0.3.2"));
        assert!(version_gt("0.5.2-beta.1", "0.5.1-fork.20261210"));
        assert!(version_gt("0.5.2-beta.2", "0.5.2-beta.1"));
        assert!(!version_gt("0.5.2-beta.1", "0.5.2-beta.2"));
        assert!(version_gt("0.5.2-rc.1", "0.5.2-beta.2"));
        assert!(version_gt("0.5.2", "0.5.2-rc.1"));
    }

    /// This channel's tags carry a `-fork.<day>` suffix on the core version
    /// of the upstream release, so a fork build must replace the release it
    /// was cut from, and later days must replace earlier ones.
    #[test]
    fn fork_builds_sort_after_the_release_they_were_cut_from() {
        assert!(version_gt("0.4.1-fork.20261209", "0.4.1"));
        assert!(version_gt("0.4.1-fork.20261210", "0.4.1-fork.20261209"));
        assert!(version_gt("0.4.1-fork.20261209.2", "0.4.1-fork.20261209"));
        assert!(!version_gt("0.4.1-fork.20261209", "0.4.1-fork.20261209"));
        assert!(
            !version_gt("0.4.1", "0.4.1-fork.20261209"),
            "a plain release is not newer than its fork build"
        );
        assert!(
            version_gt("0.4.2", "0.4.1-fork.20261210"),
            "a newer core version beats any earlier fork build"
        );
    }

    /// The channel is this fork's, never upstream's: their archives name a
    /// different binary and the swap would install it over ours.
    #[test]
    fn the_channel_is_this_forks_repository() {
        assert_eq!(
            releases_api(),
            "https://api.github.com/repos/misswell/rustman/releases?per_page=30"
        );
    }

    fn release(tag: &str, draft: bool) -> GhRelease {
        GhRelease {
            tag_name: tag.to_owned(),
            draft,
            assets: Vec::new(),
        }
    }

    #[test]
    fn newest_published_release_includes_betas_and_ignores_drafts() {
        let releases = vec![
            release("v0.5.1-fork.20261210", false),
            release("v0.5.2-beta.1", false),
            release("v0.5.2-beta.2", false),
            release("v0.6.0", true),
        ];
        assert_eq!(newest_release(releases).unwrap().tag_name, "v0.5.2-beta.2");
        assert!(newest_release(Vec::new()).is_none());
        assert!(
            newest_release(vec![release("v0.6.0", true)]).is_none(),
            "drafts are never offered"
        );
    }

    fn asset(name: &str) -> GhAsset {
        GhAsset {
            name: name.to_owned(),
            browser_download_url: format!(
                "https://github.com/misswell/rustman/releases/download/v1.2.3/{name}"
            ),
        }
    }

    /// Never install the upstream application's binary over this fork.
    #[test]
    fn another_projects_archive_is_never_the_update() {
        let assets = vec![
            asset("rustman-linux-x86_64.tar.gz"),
            asset("Rustman-linux-x86_64.tar.gz"),
        ];
        let err = pick_asset(&assets, "1.2.3", "linux-x86_64", ".tar.gz").unwrap_err();
        assert!(matches!(err, UpdateError::NoAsset { .. }), "{err}");
    }

    #[test]
    fn picks_the_tarball_not_the_dmg_when_both_contain_the_target() {
        for assets in [
            vec![
                asset("RustmanX-macos-universal.dmg"),
                asset("RustmanX-macos-universal.tar.gz"),
            ],
            vec![
                asset("RustmanX-macos-universal.tar.gz"),
                asset("RustmanX-macos-universal.dmg"),
            ],
        ] {
            let picked = pick_asset(&assets, "1.2.3", "macos-universal", ".tar.gz").unwrap();
            assert_eq!(picked.name, "RustmanX-macos-universal.tar.gz");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_app_bundle_install_picks_the_dmg() {
        let assets = [
            asset("RustmanX-macos-universal.tar.gz"),
            asset("RustmanX-macos-universal.dmg"),
        ];
        let picked = pick_asset(&assets, "1.2.3", "macos-universal", ".dmg").unwrap();
        assert_eq!(picked.name, "RustmanX-macos-universal.dmg");
    }

    #[test]
    fn never_picks_a_cli_archive() {
        let assets = [
            "rustman-cli-x86_64-linux.tar.gz",
            "rustman-cli-aarch64-linux.tar.gz",
            "rustman-cli-universal-macos.tar.gz",
            "rustman-cli-x86_64-windows.zip",
            "rustman-cli-aarch64-windows.zip",
            "RustmanX-linux-x86_64.tar.gz",
            "RustmanX-linux-aarch64.tar.gz",
            "RustmanX-linux-x86_64.AppImage",
            "RustmanX-linux-aarch64.AppImage",
            "RustmanX-macos-universal.tar.gz",
            "RustmanX-windows-x86_64.zip",
            "RustmanX-windows-aarch64.zip",
        ]
        .map(asset);
        for (target, extension, app) in [
            ("linux-x86_64", ".tar.gz", "RustmanX-linux-x86_64.tar.gz"),
            ("linux-aarch64", ".tar.gz", "RustmanX-linux-aarch64.tar.gz"),
            (
                "linux-x86_64",
                ".AppImage",
                "RustmanX-linux-x86_64.AppImage",
            ),
            (
                "linux-aarch64",
                ".AppImage",
                "RustmanX-linux-aarch64.AppImage",
            ),
            (
                "macos-universal",
                ".tar.gz",
                "RustmanX-macos-universal.tar.gz",
            ),
            ("windows-x86_64", ".zip", "RustmanX-windows-x86_64.zip"),
            ("windows-aarch64", ".zip", "RustmanX-windows-aarch64.zip"),
        ] {
            assert_eq!(
                pick_asset(&assets, "1.2.3", target, extension)
                    .unwrap()
                    .name,
                app
            );
        }
    }

    #[test]
    fn errors_clearly_when_no_matching_asset_exists() {
        let assets = vec![asset("RustmanX-macos-universal.dmg")];
        let err = pick_asset(&assets, "1.2.3", "macos-universal", ".tar.gz")
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            "release 1.2.3 has no 'RustmanX-macos-universal.tar.gz' asset"
        );
    }

    #[test]
    fn never_picks_a_nokit_asset() {
        let assets = vec![
            asset("RustmanX-linux-x86_64-nokit.tar.gz"),
            asset("RustmanX-other-linux-x86_64.tar.gz"),
            asset("RustmanX-linux-x86_64-extra.tar.gz"),
            asset("RustmanX-linux-x86_64.tar.gz"),
        ];
        let picked = pick_asset(&assets, "1.2.3", "linux-x86_64", ".tar.gz").unwrap();
        assert_eq!(picked.name, "RustmanX-linux-x86_64.tar.gz");
    }

    const ARCHIVE: &[u8] = b"archive bytes";

    #[test]
    fn an_archive_is_checked_against_its_own_line() {
        // Independent test vector for the bytes in ARCHIVE.
        let actual = "cc9c340301ad4ba5e54aa24b442ff938d1ed84f7f32c4c5a73773c58af37bd1b";
        let list = format!("{}  other.zip\n{actual}  a.zip", "0".repeat(64));
        let expected = checksum("a.zip", list.as_bytes()).unwrap();
        verify(ARCHIVE, "a.zip", expected).unwrap();
        assert!(matches!(
            verify(b"tampered", "a.zip", expected),
            Err(UpdateError::ChecksumMismatch(_))
        ));
        let binary = format!("{} *a.zip", actual.to_uppercase());
        verify(
            ARCHIVE,
            "a.zip",
            checksum("a.zip", binary.as_bytes()).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            checksum("missing.zip", list.as_bytes()),
            Err(UpdateError::NoChecksum(_))
        ));
        for invalid in [
            format!("{list}\n{binary}"),
            format!("{}  a.zip", "z".repeat(64)),
            "1234  a.zip".to_owned(),
        ] {
            assert!(matches!(
                checksum("a.zip", invalid.as_bytes()),
                Err(UpdateError::BadChecksums)
            ));
        }
        assert!(matches!(
            checksum("a.zip", &[0xff]),
            Err(UpdateError::BadChecksums)
        ));
    }

    #[test]
    fn both_files_must_belong_to_the_exact_official_release() {
        let mut release = release("v1.2.3", false);
        let pick = |r: &GhRelease| release_asset(r, "windows-x86_64", ".zip");
        release.assets.push(asset("RustmanX-windows-x86_64.zip"));
        assert!(matches!(
            pick(&release),
            Err(UpdateError::MissingChecksums(release)) if release == "1.2.3"
        ));
        release.assets.push(asset(CHECKSUMS_ASSET));
        let canonical = pick(&release).unwrap();
        assert_eq!(canonical.name, "RustmanX-windows-x86_64.zip");
        for name in ["RustmanX-windows-x86_64.zip", CHECKSUMS_ASSET] {
            let url = asset(name).browser_download_url;
            for bad in [
                url.replace("https:", "http:"),
                url.replace("github.com", "github.com.example.org"),
                url.replace("github.com", "release-assets.githubusercontent.com"),
                url.replace("github.com", "user@github.com"),
                url.replace("github.com", "github.com:8443"),
                url.replace("misswell", "another-owner"),
                url.replace("/rustman/", "/another-project/"),
                url.replace("v1.2.3", "v1.2.2"),
                format!("{url}.other"),
                format!("{url}?token=secret"),
            ] {
                let file = release.assets.iter_mut().find(|a| a.name == name).unwrap();
                file.browser_download_url = bad;
                assert!(matches!(pick(&release), Err(UpdateError::Untrusted)));
            }
            let file = release.assets.iter_mut().find(|a| a.name == name).unwrap();
            file.browser_download_url = url;
        }

        for tag in ["v1/../another", "v1%2F..", "v1?x", "v1#x", ".."] {
            tag.clone_into(&mut release.tag_name);
            for file in &mut release.assets {
                file.browser_download_url = asset(&file.name)
                    .browser_download_url
                    .replace("v1.2.3", tag);
            }
            assert!(matches!(pick(&release), Err(UpdateError::Untrusted)));
        }
    }

    #[test]
    fn redirects_only_allow_https_github_release_storage() {
        for url in [
            "https://objects.githubusercontent.com/x",
            "https://release-assets.githubusercontent.com/x?sig=signed",
        ] {
            assert!(storage_redirect(url).is_ok(), "{url}");
        }
        for url in [
            "/relative",
            "http://objects.githubusercontent.com/x",
            "https://github.com/other/project/releases/download/v1/x",
            "https://api.github.com/x",
            "https://objects.githubusercontent.com.evil.test/x",
            "https://user:pw@objects.githubusercontent.com/x",
            "https://objects.githubusercontent.com:8443/x",
            "https://objects.githubusercontent.com/x#fragment",
            "https://127.0.0.1/x",
        ] {
            assert!(storage_redirect(url).is_err(), "{url}");
        }
    }

    fn update(version: &str) -> UpdateInfo {
        UpdateInfo {
            version: version.to_owned(),
            current: "1.0.0".to_owned(),
            asset: Asset {
                name: "a.zip".into(),
                url: "https://github.com/a.zip".into(),
                checksums: "https://github.com/SHA256SUMS".into(),
            },
        }
    }

    #[tokio::test]
    async fn an_install_that_is_not_newer_is_refused_before_any_download() {
        for version in ["1.0.0", "0.9.9"] {
            let err = install(&update(version), "1.0.0", &|_| {})
                .await
                .unwrap_err();
            assert!(matches!(err, UpdateError::NotNewer { .. }), "{err}");
        }
    }

    fn test_client() -> Client {
        client_builder("1.0.0")
            .https_only(false)
            .no_proxy()
            .build()
            .unwrap()
    }

    /// Serves one response, whatever is asked.
    fn serve(response: Vec<u8>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a.zip", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0; 4096];
            assert!(stream.read(&mut buf).unwrap() > 0);
            stream.write_all(&response).unwrap();
        });
        url
    }

    #[tokio::test]
    async fn a_download_past_its_limit_is_refused() {
        let client = test_client();
        let declared = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n".to_vec());
        assert!(matches!(
            download(&client, &declared, 10, &mut |_, _| {}).await,
            Err(UpdateError::TooLarge(10))
        ));

        let mut chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        chunked.extend_from_slice(b"8\r\n12345678\r\n8\r\n12345678\r\n0\r\n\r\n");
        assert!(matches!(
            download(&client, &serve(chunked), 10, &mut |_, _| {}).await,
            Err(UpdateError::TooLarge(10))
        ));

        let small = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc".to_vec());
        assert_eq!(
            download(&client, &small, 10, &mut |_, _| {}).await.unwrap(),
            b"abc"
        );
    }

    /// Progress is reported per chunk, with the announced total, so a UI can
    /// draw a real bar instead of an indeterminate spinner.
    #[tokio::test]
    async fn a_download_reports_its_progress_against_the_announced_size() {
        let client = test_client();
        let mut chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        chunked.extend_from_slice(b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n");
        let mut seen = Vec::new();
        let body = download(&client, &serve(chunked), 64, &mut |received, total| {
            seen.push((received, total));
        })
        .await
        .unwrap();
        assert_eq!(body, b"abcde");
        assert_eq!(
            seen,
            [(3, None), (5, None)],
            "chunked responses announce no size"
        );
    }

    #[tokio::test]
    async fn redirects_are_checked_before_following_and_never_returned_as_content() {
        let client = test_client();
        let redirect = b"HTTP/1.1 302 Found\r\nLocation: https://example.invalid/?sig=secret\r\nContent-Length: 0\r\n\r\n";
        let api = client.get(serve(redirect.to_vec())).send().await.unwrap();
        assert!(matches!(
            require_ok(api),
            Err(UpdateError::UnexpectedStatus(StatusCode::FOUND))
        ));
        let err = download_response(&client, &serve(redirect.to_vec()))
            .await
            .unwrap_err();
        assert!(matches!(err, UpdateError::Untrusted));
        assert!(!err.to_string().contains("secret"));
        let missing = serve(b"HTTP/1.1 302 Found\r\nContent-Length: 0\r\n\r\n".to_vec());
        assert!(matches!(
            download_response(&client, &missing).await,
            Err(UpdateError::Untrusted)
        ));
    }

    #[tokio::test]
    async fn download_errors_do_not_display_signed_urls() {
        let missing = serve(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec());
        let err = download_response(&test_client(), &format!("{missing}?sig=secret"))
            .await
            .unwrap_err();
        assert!(!err.to_string().contains("secret"));
        assert!(err.to_string().contains("404"));
    }
}
