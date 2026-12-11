//! Permission checks and the URL deny list.

use std::net::IpAddr;

use reqwest::Url;
use rustman_core::run::UrlGuard;

use crate::error::ServiceError;
use crate::settings::{NetworkPolicy, PermissionMode};

/// Cloud instance metadata services. They answer unauthenticated requests
/// with credentials, so no tool may reach them by accident.
const METADATA_IPS: [&str; 5] = [
    "169.254.169.254",
    "169.254.169.253",
    "169.254.170.2",
    "100.100.100.200",
    "fd00:ec2::254",
];

const METADATA_HOSTS: [&str; 4] = [
    "metadata.google.internal",
    "metadata",
    "instance-data",
    "instance-data.ec2.internal",
];

/// What an operation needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Read,
    Write,
    Delete,
    Send,
    Run,
    Secrets,
    LoadTest,
}

/// Whether `mode` allows `action`, with `confirmed` for deletes.
pub(crate) fn authorize(
    mode: PermissionMode,
    action: Action,
    confirmed: bool,
) -> Result<(), ServiceError> {
    if matches!(mode, PermissionMode::ReadOnly) {
        return if matches!(action, Action::Read) {
            Ok(())
        } else {
            Err(ServiceError::PermissionDenied(format!(
                "{} mode doesn't allow {}",
                mode.as_str(),
                action_name(action)
            )))
        };
    }

    if matches!(action, Action::Secrets) && !matches!(mode, PermissionMode::FullAccess) {
        return Err(ServiceError::PermissionDenied(
            "revealing secrets needs full_access mode".to_owned(),
        ));
    }

    if matches!(action, Action::LoadTest) {
        if !matches!(mode, PermissionMode::FullAccess) {
            return Err(ServiceError::PermissionDenied(
                "load tests and benchmarks need full_access mode".to_owned(),
            ));
        }
        if !confirmed {
            return Err(ServiceError::ConfirmationRequired(
                "load tests need confirm: true".to_owned(),
            ));
        }
    }

    if matches!(action, Action::Delete) && !confirmed {
        return Err(ServiceError::ConfirmationRequired(format!(
            "deleting data needs confirm: true{}",
            if matches!(mode, PermissionMode::FullAccess) {
                ", even in full_access mode"
            } else {
                ""
            }
        )));
    }

    Ok(())
}

fn action_name(action: Action) -> &'static str {
    match action {
        Action::Read => "reading",
        Action::Write => "writing",
        Action::Delete => "deleting",
        Action::Send => "sending requests",
        Action::Run => "running requests",
        Action::Secrets => "revealing secrets",
        Action::LoadTest => "load tests",
    }
}

/// Whether `ip` belongs to a cloud metadata service.
pub fn is_metadata_ip(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        IpAddr::V4(v4) => IpAddr::V4(v4),
    };
    METADATA_IPS
        .iter()
        .filter_map(|known| known.parse::<IpAddr>().ok())
        .any(|known| known == ip)
}

fn is_metadata_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    METADATA_HOSTS.contains(&host.as_str())
}

fn private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| v4.is_loopback() || v4.is_private() || v4.is_link_local())
        }
    }
}

/// Rejects a URL the policy doesn't allow. `resolve` additionally looks up
/// host names, which costs a DNS query; redirects use the literal check only.
pub(crate) async fn check_url(
    policy: &NetworkPolicy,
    url: &str,
    resolve: bool,
) -> Result<Url, ServiceError> {
    let parsed = Url::parse(url).map_err(|e| ServiceError::Invalid(format!("invalid URL: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ServiceError::Blocked(format!(
            "{} URLs aren't allowed",
            parsed.scheme()
        )));
    }
    let Some(host) = parsed.host_str() else {
        return Err(ServiceError::Invalid("the URL has no host".to_owned()));
    };
    check_host(policy, host)?;
    if resolve && host.parse::<IpAddr>().is_err() {
        let port = parsed.port_or_known_default().unwrap_or(80);
        let addrs = tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| ServiceError::Blocked(format!("cannot resolve {host}: {e}")))?;
        for addr in addrs {
            check_ip(policy, addr.ip())?;
        }
    }
    Ok(parsed)
}

/// The guard the transport calls for every redirect target. It carries the
/// same policy as the first URL, so a redirect can't get around a deny list
/// or the private/public switch by pointing somewhere else.
pub(crate) fn redirect_guard(policy: NetworkPolicy) -> UrlGuard {
    std::sync::Arc::new(move |url| {
        let parsed = Url::parse(url).map_err(|error| format!("invalid redirect URL: {error}"))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(format!("{} redirects aren't allowed", parsed.scheme()));
        }
        let Some(host) = parsed.host_str() else {
            return Err("the redirect has no host".to_owned());
        };
        check_host(&policy, host).map_err(|error| error.to_string())?;
        // A redirect can name a different host. Resolve it here too, or a
        // DNS name pointing at an address the policy refuses would slip
        // through. This runs on the transport thread and blocks briefly.
        if host.parse::<IpAddr>().is_err() {
            use std::net::ToSocketAddrs;
            let port = parsed.port_or_known_default().unwrap_or(443);
            let addresses = (host, port)
                .to_socket_addrs()
                .map_err(|error| format!("cannot resolve redirect host {host}: {error}"))?;
            for address in addresses {
                check_ip(&policy, address.ip()).map_err(|error| error.to_string())?;
            }
        }
        Ok(())
    })
}

pub(crate) fn check_host(policy: &NetworkPolicy, host: &str) -> Result<(), ServiceError> {
    let host = host.trim_matches(['[', ']']);
    let lowered = host.to_ascii_lowercase();
    if is_metadata_host(&lowered) {
        return Err(ServiceError::Blocked(format!(
            "{host} is a cloud metadata service"
        )));
    }
    if policy
        .denied_hosts
        .iter()
        .any(|denied| denied.eq_ignore_ascii_case(&lowered))
    {
        return Err(ServiceError::Blocked(format!("{host} is denied by policy")));
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        check_ip(policy, ip)?;
    }
    Ok(())
}

pub(crate) fn check_ip(policy: &NetworkPolicy, ip: IpAddr) -> Result<(), ServiceError> {
    if is_metadata_ip(ip) {
        return Err(ServiceError::Blocked(format!(
            "{ip} is a cloud metadata service"
        )));
    }
    let private = private_ip(ip);
    if private && !policy.allow_private {
        return Err(ServiceError::Blocked(format!(
            "{ip} is a private address, and private access is off"
        )));
    }
    if !private && !policy.allow_public {
        return Err(ServiceError::Blocked(format!(
            "{ip} is a public address, and public access is off"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn metadata_addresses_are_refused() {
        let policy = NetworkPolicy::default();
        for url in [
            "http://169.254.169.254/latest/meta-data/",
            "http://[fd00:ec2::254]/",
            "http://metadata.google.internal/computeMetadata/v1/",
            "http://100.100.100.200/latest/meta-data/",
        ] {
            assert!(check_url(&policy, url, false).await.is_err(), "{url}");
        }
    }

    #[tokio::test]
    async fn loopback_is_allowed_by_default_and_can_be_turned_off() {
        assert!(
            check_url(&NetworkPolicy::default(), "http://127.0.0.1:8080", false)
                .await
                .is_ok()
        );
        let closed = NetworkPolicy {
            allow_private: false,
            ..NetworkPolicy::default()
        };
        assert!(
            check_url(&closed, "http://127.0.0.1:8080", false)
                .await
                .is_err()
        );
        assert!(
            check_url(&closed, "http://localhost:8080", false)
                .await
                .is_ok(),
            "host names are resolved at send time"
        );
    }

    #[test]
    fn redirects_to_metadata_are_refused() {
        let open = redirect_guard(NetworkPolicy::default());
        assert!(open("http://169.254.169.254/").is_err());
        assert!(open("https://metadata.google.internal/").is_err());
        assert!(open("https://127.0.0.1/").is_ok());
        assert!(open("file:///etc/passwd").is_err());
    }

    #[test]
    fn a_redirect_obeys_the_same_private_and_denied_rules() {
        let closed = redirect_guard(NetworkPolicy {
            allow_private: false,
            ..NetworkPolicy::default()
        });
        assert!(closed("http://127.0.0.1/").is_err());
        assert!(closed("http://[::1]/").is_err());
        let denied = redirect_guard(NetworkPolicy {
            denied_hosts: vec!["internal.test".into()],
            ..NetworkPolicy::default()
        });
        assert!(denied("https://internal.test/api").is_err());
    }

    #[test]
    fn read_only_allows_only_reads() {
        assert!(authorize(PermissionMode::ReadOnly, Action::Read, false).is_ok());
        assert!(authorize(PermissionMode::ReadOnly, Action::Send, false).is_err());
        assert_eq!(
            authorize(PermissionMode::ReadOnly, Action::Delete, true),
            Err(ServiceError::PermissionDenied(
                "read_only mode doesn't allow deleting".to_owned()
            ))
        );
        assert!(authorize(PermissionMode::ReadWrite, Action::Delete, false).is_err());
        assert!(authorize(PermissionMode::ReadWrite, Action::Delete, true).is_ok());
        assert!(authorize(PermissionMode::ReadWrite, Action::Secrets, true).is_err());
        assert!(
            authorize(PermissionMode::ReadWrite, Action::LoadTest, true).is_err(),
            "read_write can send once, not hammer a server"
        );
        assert!(authorize(PermissionMode::FullAccess, Action::Secrets, false).is_ok());
        assert_eq!(
            authorize(PermissionMode::FullAccess, Action::LoadTest, false),
            Err(ServiceError::ConfirmationRequired(
                "load tests need confirm: true".to_owned()
            ))
        );
        assert!(authorize(PermissionMode::FullAccess, Action::LoadTest, true).is_ok());
        assert_eq!(
            authorize(PermissionMode::FullAccess, Action::Delete, false),
            Err(ServiceError::ConfirmationRequired(
                "deleting data needs confirm: true, even in full_access mode".to_owned()
            ))
        );
        assert!(authorize(PermissionMode::FullAccess, Action::Delete, true).is_ok());
    }
}
