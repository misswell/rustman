use std::time::{Duration, Instant};

use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue};
use reqwest::redirect::Policy;
use reqwest::{Client, ClientBuilder, NoProxy, Proxy, Url};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::archive;
use crate::error::UpdateError;
use crate::proxy;
use crate::{Asset, Progress, UpdateInfo};

/// The update channel: this fork's own releases. Upstream's
/// (`rust-man-org/rustman`) is a different product — different binary name,
/// different bundle id — so its archives must never be offered here.
const DEFAULT_REPO: &str = "misswell/rustman";

/// Points the updater at another repository of the same shape, for a staging
/// channel or a mirror. `owner/repo`; anything else is ignored.
const REPO_VAR: &str = "RUSTMANX_UPDATE_REPO";

/// The archive prefix this channel publishes. Assets without it belong to
/// the other project on this workspace (Rustman's own releases), whose binary
/// must never be installed here: it is a different product with a different
/// name, and swapping it in would replace this app with that one.
const ASSET_PREFIX: &str = "RustmanX-";

/// The archive type the updater installs. The macOS release also uploads a
/// DMG whose name holds the same platform token, so the name alone can't
/// pick the right asset.
#[cfg(not(target_os = "windows"))]
const ASSET_EXTENSION: &str = ".tar.gz";
#[cfg(target_os = "windows")]
const ASSET_EXTENSION: &str = ".zip";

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

/// Where an update may come from: GitHub, and the storage hosts its release
/// downloads redirect to. Always over HTTPS.
const DOWNLOAD_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// Public GitHub download proxies, tried only after GitHub itself is slow
/// or unreachable. They can change which bytes arrive and how fast, never
/// whether they are accepted: a mirror is used only when the release's
/// `SHA256SUMS` was fetched from GitHub first and verifies the archive.
const MIRRORS: &[(&str, &str)] = &[
    ("ghfast.top", "https://ghfast.top/"),
    ("gh-proxy.com", "https://gh-proxy.com/"),
    ("ghproxy.net", "https://ghproxy.net/"),
    ("ghproxy.link", "https://ghproxy.link/"),
];

/// Larger than any release archive; a download past it is refused.
const MAX_ARCHIVE_BYTES: usize = 256 * 1024 * 1024;
const MAX_CHECKSUMS_BYTES: usize = 64 * 1024;
const MAX_REDIRECTS: usize = 10;
const HEX: &[u8; 16] = b"0123456789abcdef";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);
const READ_TIMEOUT: Duration = Duration::from_secs(20);

/// A route that delivers less than this after its grace period is assumed
/// to be the slow GitHub path, so the next mirror gets a turn.
const MIN_RATE_BYTES_PER_SEC: u64 = 100 * 1024;
const SLOW_GRACE: Duration = Duration::from_secs(8);
const STALL_TIMEOUT: Duration = Duration::from_secs(15);

/// An API token for this channel's repository, sent to the GitHub API only,
/// and only when set here rather than picked up from a CI-style
/// `GITHUB_TOKEN`.
const TOKEN_VAR: &str = "RUSTMANX_GITHUB_TOKEN";

/// The channel's repository: [`DEFAULT_REPO`], or [`REPO_VAR`] when it holds
/// an `owner/repo`.
fn repo() -> String {
    repo_from(std::env::var(REPO_VAR).ok())
}

fn repo_from(overridden: Option<String>) -> String {
    overridden
        .map(|slug| slug.trim().to_owned())
        .filter(|slug| {
            slug.split_once('/')
                .is_some_and(|(owner, repo)| !owner.is_empty() && !repo.is_empty())
        })
        .unwrap_or_else(|| DEFAULT_REPO.to_owned())
}

fn releases_api() -> String {
    releases_api_for(&repo())
}

fn releases_api_for(slug: &str) -> String {
    format!("https://api.github.com/repos/{slug}/releases?per_page=30")
}

pub(crate) async fn check(current: &str) -> Result<Option<UpdateInfo>, UpdateError> {
    let target = asset_target()?;
    let proxy = update_proxy().await;
    let release = newest_release(fetch_releases(current, proxy.as_deref()).await?)
        .ok_or(UpdateError::NoRelease)?;
    let latest = latest_version(&release);
    if !version_gt(&latest, current) {
        return Ok(None);
    }
    let archive = pick_asset(&release.assets, &latest, target, ASSET_EXTENSION)?;
    let checksums = release
        .assets
        .iter()
        .find(|a| a.name == CHECKSUMS_ASSET)
        .map(|a| trusted(&a.browser_download_url))
        .transpose()?;
    Ok(Some(UpdateInfo {
        version: latest,
        current: current.to_owned(),
        asset: Asset {
            name: archive.name.clone(),
            url: trusted(&archive.browser_download_url)?,
            checksums,
        },
    }))
}

/// Installs exactly the release `update` describes, which [`check`] found
/// and the user accepted, after making sure it is still newer than
/// `current` and, when the release lists checksums, that the archive
/// matches its own.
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
    let proxy = update_proxy().await;
    let direct = download_client(current, proxy.as_deref(), Redirects::Github)?;
    let asset = &update.asset;
    // Fetching the checksum list first is not just ordering: it is the trust
    // anchor that lets a third-party mirror carry the archive at all.
    let checksums = match &asset.checksums {
        Some(url) => Some(download(&direct, url, MAX_CHECKSUMS_BYTES, &mut |_, _| {}, None).await?),
        None => None,
    };
    let routes = archive_routes(
        &asset.url,
        checksums.is_some(),
        &direct,
        current,
        proxy.as_deref(),
    )?;
    let expected = checksums
        .as_deref()
        .map(|checksums| (checksums, asset.name.as_str()));
    let archive = download_routes(&routes, MAX_ARCHIVE_BYTES, expected, |received, total| {
        progress(Progress { received, total });
    })
    .await?;
    tokio::task::spawn_blocking(move || archive::replace_running_binary(&archive)).await??;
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

/// Resolving a proxy reads environment variables and probes loopback ports,
/// so it runs off the async runtime.
async fn update_proxy() -> Option<String> {
    let detected = tokio::task::spawn_blocking(proxy::detect)
        .await
        .ok()
        .flatten();
    if let Some(url) = &detected
        && let Ok(parsed) = Url::parse(url)
    {
        log::info!("update traffic uses proxy {}", proxy_label(&parsed));
    }
    detected
}

/// Scheme, host and port only: proxy URLs in environment variables may
/// carry user credentials.
fn proxy_label(url: &Url) -> String {
    match (url.host_str(), url.port()) {
        (Some(host), Some(port)) => format!("{}://{host}:{port}", url.scheme()),
        (Some(host), None) => format!("{}://{host}", url.scheme()),
        _ => "configured".to_owned(),
    }
}

#[derive(Clone, Copy)]
enum Redirects {
    /// The canonical download path: only GitHub and the storage hosts it
    /// redirects to.
    Github,
    /// A mirror may redirect to its own HTTPS CDN. The bytes are checked
    /// against the GitHub checksum, so the host doesn't need to be pinned.
    AnyHttps,
}

fn redirect_policy(redirects: Redirects) -> Policy {
    Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else {
            let allowed = match redirects {
                Redirects::Github => is_trusted(attempt.url()),
                Redirects::AnyHttps => attempt.url().scheme() == "https",
            };
            if allowed {
                attempt.follow()
            } else {
                let to = attempt.url().to_string();
                attempt.error(format!("refusing a redirect to {to}"))
            }
        }
    })
}

fn client_builder(
    current: &str,
    proxy: Option<&str>,
    redirects: Redirects,
) -> Result<ClientBuilder, UpdateError> {
    let mut builder = Client::builder()
        .user_agent(format!("rustmanx/{current}"))
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .redirect(redirect_policy(redirects));
    if let Some(proxy) = proxy {
        builder = builder.proxy(Proxy::all(proxy)?.no_proxy(NoProxy::from_env()));
    }
    Ok(builder)
}

/// The client for the GitHub API, the only one that may carry a token.
fn api_client(current: &str, proxy: Option<&str>) -> Result<Client, UpdateError> {
    let mut headers = HeaderMap::new();
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("application/vnd.github+json"),
    );
    if let Ok(token) = std::env::var(TOKEN_VAR) {
        match HeaderValue::from_str(&format!("Bearer {token}")) {
            Ok(value) => {
                headers.insert(AUTHORIZATION, value);
            }
            Err(_) => log::warn!("ignoring a {TOKEN_VAR} that isn't a valid header"),
        }
    }
    Ok(client_builder(current, proxy, Redirects::Github)?
        .default_headers(headers)
        .build()?)
}

/// The client for release downloads: no credentials, and redirects limited
/// according to the route.
fn download_client(
    current: &str,
    proxy: Option<&str>,
    redirects: Redirects,
) -> Result<Client, UpdateError> {
    Ok(client_builder(current, proxy, redirects)?.build()?)
}

async fn fetch_releases(current: &str, proxy: Option<&str>) -> Result<Vec<GhRelease>, UpdateError> {
    Ok(api_client(current, proxy)?
        .get(releases_api())
        .send()
        .await?
        .error_for_status()?
        .json::<Vec<GhRelease>>()
        .await?)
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

/// `url` when it is HTTPS on one of the [`DOWNLOAD_HOSTS`].
fn trusted(url: &str) -> Result<String, UpdateError> {
    match Url::parse(url) {
        Ok(parsed) if is_trusted(&parsed) => Ok(url.to_owned()),
        _ => Err(UpdateError::Untrusted(url.to_owned())),
    }
}

fn is_trusted(url: &Url) -> bool {
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|host| DOWNLOAD_HOSTS.contains(&host))
}

/// One place an archive can be fetched from.
struct Route {
    label: &'static str,
    url: String,
    client: Client,
    /// When set, a download that is still crawling after the watchdog's
    /// grace period gives the next route a turn.
    watchdog: Option<Watchdog>,
}

/// The pure part of route selection, so the ordering and the mirror-only-
/// when-verified rule are testable without a network.
struct RouteSpec {
    label: &'static str,
    url: String,
    direct: bool,
    watchdog: bool,
}

fn mirror_url(base: &str, canonical: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), canonical)
}

fn route_specs(asset_url: &str, verifiable: bool) -> Result<Vec<RouteSpec>, UpdateError> {
    let canonical = trusted(asset_url)?;
    let mut routes = vec![RouteSpec {
        label: "GitHub",
        url: canonical.clone(),
        direct: true,
        watchdog: verifiable,
    }];
    if verifiable {
        for &(label, base) in MIRRORS {
            routes.push(RouteSpec {
                label,
                url: mirror_url(base, &canonical),
                direct: false,
                watchdog: true,
            });
        }
        // Every mirror can be down tomorrow. A slow GitHub is still better
        // than no update, so retry it without the speed cutoff last.
        routes.push(RouteSpec {
            label: "GitHub (retry)",
            url: canonical,
            direct: true,
            watchdog: false,
        });
    }
    Ok(routes)
}

fn archive_routes(
    asset_url: &str,
    verifiable: bool,
    direct: &Client,
    current: &str,
    proxy: Option<&str>,
) -> Result<Vec<Route>, UpdateError> {
    let mirror = download_client(current, proxy, Redirects::AnyHttps)?;
    Ok(route_specs(asset_url, verifiable)?
        .into_iter()
        .map(|spec| Route {
            label: spec.label,
            url: spec.url,
            client: if spec.direct {
                direct.clone()
            } else {
                mirror.clone()
            },
            watchdog: spec.watchdog.then_some(Watchdog::DEFAULT),
        })
        .collect())
}

#[derive(Clone, Copy)]
struct Watchdog {
    grace: Duration,
    min_rate: u64,
}

impl Watchdog {
    const DEFAULT: Self = Self {
        grace: SLOW_GRACE,
        min_rate: MIN_RATE_BYTES_PER_SEC,
    };
}

/// Downloads from the first route that delivers a complete archive. A route
/// that stalls or is still slower than [`MIN_RATE_BYTES_PER_SEC`] after its
/// grace period is abandoned for the next one. When `checksums` is given,
/// only an archive that matches it ends the search: a mirror serving an
/// error page or altered bytes is just another failed route.
async fn download_routes(
    routes: &[Route],
    limit: usize,
    checksums: Option<(&[u8], &str)>,
    mut on_chunk: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, UpdateError> {
    let mut last = None;
    for route in routes {
        log::info!("update download via {}", route.label);
        match download(
            &route.client,
            &route.url,
            limit,
            &mut on_chunk,
            route.watchdog,
        )
        .await
        {
            Ok(body) => {
                if let Some((list, name)) = checksums
                    && let Err(e) = verify(&body, name, list)
                {
                    log::warn!("update route {} served a bad archive: {e}", route.label);
                    last = Some(e);
                    continue;
                }
                return Ok(body);
            }
            Err(e) => {
                log::warn!("update route {} failed: {e}", route.label);
                last = Some(e);
            }
        }
    }
    Err(UpdateError::AllRoutes(last.map_or_else(
        || "no route was tried".to_owned(),
        |e| e.to_string(),
    )))
}

/// The body at `url`, read as it streams in, and refused once it passes
/// `limit` bytes. A chunk that takes longer than [`STALL_TIMEOUT`] ends the
/// attempt, and `watchdog` may end it early when the route is merely slow.
async fn download(
    client: &Client,
    url: &str,
    limit: usize,
    on_chunk: &mut impl FnMut(u64, Option<u64>),
    watchdog: Option<Watchdog>,
) -> Result<Vec<u8>, UpdateError> {
    let started = Instant::now();
    let mut response = client.get(url).send().await?.error_for_status()?;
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
        if let Some(watchdog) = watchdog {
            let elapsed = started.elapsed();
            if elapsed >= watchdog.grace {
                let mostly_done = expected > 0 && body.len() >= expected / 4;
                let rate = body.len() as f64 / elapsed.as_secs_f64().max(0.001);
                if !mostly_done && rate < watchdog.min_rate as f64 {
                    return Err(UpdateError::TooSlow);
                }
            }
        }
    }
    Ok(body)
}

/// Checks `archive` against its line in `checksums` (`<sha256>  <name>`, as
/// `sha256sum` writes it).
fn verify(archive: &[u8], name: &str, checksums: &[u8]) -> Result<(), UpdateError> {
    let checksums = std::str::from_utf8(checksums).map_err(|_| UpdateError::BadChecksums)?;
    let expected = checksums
        .lines()
        .find_map(|line| {
            let (hash, file) = line.split_once(char::is_whitespace)?;
            let file = file.trim_start().trim_start_matches('*');
            (file == name).then_some(hash)
        })
        .ok_or_else(|| UpdateError::NoChecksum(name.to_owned()))?;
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

/// The asset for `target` with `extension`, published by this channel
/// ([`ASSET_PREFIX`]). Assets with `nokit` in their name are a variant older
/// releases also published; the standard build is the one to install.
fn pick_asset<'a>(
    assets: &'a [GhAsset],
    release: &str,
    target: &'static str,
    extension: &'static str,
) -> Result<&'a GhAsset, UpdateError> {
    assets
        .iter()
        .find(|a| {
            a.name.starts_with(ASSET_PREFIX)
                && !a.name.contains("nokit")
                && a.name.contains(target)
                && a.name.ends_with(extension)
        })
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
        assert_eq!(DEFAULT_REPO, "misswell/rustman");
        assert!(
            !releases_api().contains("rust-man-org"),
            "{}",
            releases_api()
        );
        assert!(
            releases_api().ends_with("/repos/misswell/rustman/releases?per_page=30"),
            "{}",
            releases_api()
        );
    }

    #[test]
    fn the_update_repository_can_be_overridden() {
        assert_eq!(
            repo_from(Some("staging/rustmanx".to_owned())),
            "staging/rustmanx"
        );
        assert_eq!(
            repo_from(Some("  staging/rustmanx  ".to_owned())),
            "staging/rustmanx"
        );
        for malformed in ["not-a-slug", "/repo", "owner/", "", "   "] {
            assert_eq!(
                repo_from(Some(malformed.to_owned())),
                DEFAULT_REPO,
                "{malformed:?} is ignored"
            );
        }
        assert_eq!(repo_from(None), DEFAULT_REPO);
        assert_eq!(
            releases_api_for("owner/repo"),
            "https://api.github.com/repos/owner/repo/releases?per_page=30"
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
            browser_download_url: format!("https://example.test/{name}"),
        }
    }

    /// Rustman's own archives sit beside ours in no release we publish, but
    /// a fork that mirrors them must still never install their binary here.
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
            "RustmanX-macos-universal.tar.gz",
            "RustmanX-windows-x86_64.zip",
            "RustmanX-windows-aarch64.zip",
        ]
        .map(asset);
        for (target, extension, app) in [
            ("linux-x86_64", ".tar.gz", "RustmanX-linux-x86_64.tar.gz"),
            ("linux-aarch64", ".tar.gz", "RustmanX-linux-aarch64.tar.gz"),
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
        assert_eq!(err, "release 1.2.3 has no 'macos-universal*.tar.gz' asset");
    }

    #[test]
    fn never_picks_a_nokit_asset() {
        let assets = vec![
            asset("RustmanX-linux-x86_64-nokit.tar.gz"),
            asset("RustmanX-linux-x86_64.tar.gz"),
        ];
        let picked = pick_asset(&assets, "1.2.3", "linux-x86_64", ".tar.gz").unwrap();
        assert_eq!(picked.name, "RustmanX-linux-x86_64.tar.gz");
    }

    const ARCHIVE: &[u8] = b"archive bytes";

    fn sums(lines: &[String]) -> Vec<u8> {
        lines.join("\n").into_bytes()
    }

    #[test]
    fn an_archive_is_checked_against_its_own_line() {
        let actual: String = Sha256::digest(ARCHIVE)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let good = sums(&[
            format!("{} other.zip", "0".repeat(64)),
            format!("{actual}  RustmanX-linux-x86_64.tar.gz"),
        ]);
        verify(ARCHIVE, "RustmanX-linux-x86_64.tar.gz", &good).unwrap();
        let binary_mode = sums(&[format!("{} *a.zip", actual.to_uppercase())]);
        verify(ARCHIVE, "a.zip", &binary_mode).unwrap();

        let altered = sums(&[format!("{}  a.zip", "f".repeat(64))]);
        assert!(matches!(
            verify(ARCHIVE, "a.zip", &altered),
            Err(UpdateError::ChecksumMismatch(_))
        ));
        assert!(matches!(
            verify(ARCHIVE, "missing.zip", &good),
            Err(UpdateError::NoChecksum(_))
        ));
    }

    #[test]
    fn only_https_github_downloads_are_trusted() {
        for url in [
            "https://github.com/misswell/rustman/releases/download/v1/a.zip",
            "https://objects.githubusercontent.com/x",
            "https://release-assets.githubusercontent.com/x",
        ] {
            assert!(trusted(url).is_ok(), "{url}");
        }
        for url in [
            "http://github.com/a.zip",
            "https://github.com.evil.test/a.zip",
            "https://evil.test/github.com/a.zip",
            "not a url",
        ] {
            assert!(trusted(url).is_err(), "{url}");
        }
    }

    fn update(version: &str) -> UpdateInfo {
        UpdateInfo {
            version: version.to_owned(),
            current: "1.0.0".to_owned(),
            asset: Asset {
                name: "a.zip".into(),
                url: "https://github.com/a.zip".into(),
                checksums: None,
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
        let client = Client::new();
        let declared = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n".to_vec());
        assert!(matches!(
            download(&client, &declared, 10, &mut |_, _| {}, None).await,
            Err(UpdateError::TooLarge(10))
        ));

        let mut chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        chunked.extend_from_slice(b"8\r\n12345678\r\n8\r\n12345678\r\n0\r\n\r\n");
        assert!(matches!(
            download(&client, &serve(chunked), 10, &mut |_, _| {}, None).await,
            Err(UpdateError::TooLarge(10))
        ));

        let small = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc".to_vec());
        assert_eq!(
            download(&client, &small, 10, &mut |_, _| {}, None)
                .await
                .unwrap(),
            b"abc"
        );
    }

    /// Progress is reported per chunk, with the announced total, so a UI can
    /// draw a real bar instead of an indeterminate spinner.
    #[tokio::test]
    async fn a_download_reports_its_progress_against_the_announced_size() {
        let client = Client::new();
        let mut chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        chunked.extend_from_slice(b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n");
        let mut seen = Vec::new();
        let body = download(
            &client,
            &serve(chunked),
            64,
            &mut |received, total| {
                seen.push((received, total));
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(body, b"abcde");
        assert_eq!(
            seen,
            [(3, None), (5, None)],
            "chunked responses announce no size"
        );
    }

    #[test]
    fn mirrors_are_prefixed_with_the_canonical_github_url() {
        let canonical = "https://github.com/misswell/rustman/releases/download/v1.2.3/a.tar.gz";
        for &(_, base) in MIRRORS {
            assert_eq!(
                mirror_url(base, canonical),
                format!("{}/{canonical}", base.trim_end_matches('/'))
            );
        }
        assert_eq!(
            mirror_url("https://ghfast.top", canonical),
            format!("https://ghfast.top/{canonical}")
        );
    }

    #[test]
    fn mirrors_are_only_routed_when_a_github_checksum_can_verify_them() {
        let canonical = "https://github.com/misswell/rustman/releases/download/v1.2.3/a.tar.gz";
        let unverified = route_specs(canonical, false).unwrap();
        assert_eq!(unverified.len(), 1);
        assert_eq!(unverified[0].label, "GitHub");
        assert!(unverified[0].direct);
        assert!(
            !unverified[0].watchdog,
            "the only route must not cut itself off"
        );

        let verified = route_specs(canonical, true).unwrap();
        assert_eq!(verified.len(), MIRRORS.len() + 2);
        assert_eq!(verified[0].label, "GitHub");
        for route in &verified[1..=MIRRORS.len()] {
            assert!(!route.direct, "{}", route.label);
            assert!(route.url.starts_with("https://"));
            assert!(route.url.ends_with(canonical), "{}", route.url);
        }
        let last = verified.last().unwrap();
        assert_eq!(last.label, "GitHub (retry)");
        assert!(last.direct);
        assert!(
            !last.watchdog,
            "the last resort must finish a slow download"
        );
    }

    fn serve_after(response: Vec<u8>, delay: Duration) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a.zip", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0; 4096];
            assert!(stream.read(&mut buf).unwrap() > 0);
            std::thread::sleep(delay);
            stream.write_all(&response).unwrap();
        });
        url
    }

    #[tokio::test]
    async fn a_slow_route_gives_the_next_route_a_turn() {
        let slow = serve_after(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\nx\r\n".to_vec(),
            Duration::from_millis(40),
        );
        let fast = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nabcde".to_vec());
        let routes = [
            Route {
                label: "slow",
                url: slow,
                client: Client::new(),
                watchdog: Some(Watchdog {
                    grace: Duration::from_millis(1),
                    min_rate: u64::MAX,
                }),
            },
            Route {
                label: "fast",
                url: fast,
                client: Client::new(),
                watchdog: None,
            },
        ];
        assert_eq!(
            download_routes(&routes, 64, None, |_, _| {}).await.unwrap(),
            b"abcde"
        );
    }

    #[tokio::test]
    async fn a_failing_route_falls_through_to_the_next_one() {
        let missing = serve(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec());
        let found = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nok!".to_vec());
        let routes = [
            Route {
                label: "missing",
                url: missing,
                client: Client::new(),
                watchdog: None,
            },
            Route {
                label: "found",
                url: found,
                client: Client::new(),
                watchdog: None,
            },
        ];
        assert_eq!(
            download_routes(&routes, 64, None, |_, _| {}).await.unwrap(),
            b"ok!"
        );
    }

    #[tokio::test]
    async fn a_route_serving_the_wrong_bytes_falls_through() {
        let altered = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nbad!".to_vec());
        let intact = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ngood".to_vec());
        let wanted: String = Sha256::digest(b"good")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let sums = format!("{wanted}  a.zip");
        let routes = [
            Route {
                label: "altered",
                url: altered,
                client: Client::new(),
                watchdog: None,
            },
            Route {
                label: "intact",
                url: intact,
                client: Client::new(),
                watchdog: None,
            },
        ];
        assert_eq!(
            download_routes(&routes, 64, Some((sums.as_bytes(), "a.zip")), |_, _| {})
                .await
                .unwrap(),
            b"good"
        );
    }
}
