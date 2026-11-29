//! The outbound guard's rules, shared by the URL check, the resolver and redirects.

use std::{fmt, net::IpAddr};

use reqwest::Url;

use crate::{
    address::{AddressClass, classify},
    hosts::{ExtensionHosts, NormalizedHost},
};

/// Redirect hops a guarded request may follow, matching reqwest's default.
pub(crate) const MAX_REDIRECTS: usize = 10;

/// Which rule of the outbound guard refused a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BlockReason {
    /// The URL is not `http` or `https`.
    Scheme,
    /// The host is `localhost`, `*.localhost` or `*.local`.
    LocalName,
    /// The host is, or resolves to, an address that is not globally reachable.
    Address(AddressClass),
    /// The host is not one of the extension's declared hosts.
    Undeclared,
    /// The request was redirected more than ten times.
    TooManyRedirects,
}

impl fmt::Display for BlockReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scheme => f.write_str("uses a scheme other than http or https"),
            Self::LocalName => f.write_str("is a local name"),
            Self::Address(class) => write!(f, "is a {class} address"),
            Self::Undeclared => f.write_str("is not a declared host"),
            Self::TooManyRedirects => write!(f, "redirected more than {MAX_REDIRECTS} times"),
        }
    }
}

/// A refusal raised inside reqwest's resolver or redirect policy and
/// recovered from the error's source chain.
#[derive(Debug, Clone, thiserror::Error)]
#[error("blocked: {host} {reason}")]
pub(crate) struct Blocked {
    pub(crate) host: String,
    pub(crate) reason: BlockReason,
}

/// Whether loopback addresses pass the IP check. Only tests allow them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Loopback {
    Blocked,
    Allowed,
}

/// A URL's normalized host and effective port, including scheme defaults.
pub(crate) type Target = (NormalizedHost, Option<u16>);

/// Everything one extension's guarded client checks.
#[derive(Debug)]
pub(crate) struct Policy {
    pub(crate) hosts: ExtensionHosts,
    /// The configured proxy's own host, which the resolver must reach.
    pub(crate) proxy_host: Option<NormalizedHost>,
    /// Whether only the proxy endpoint is resolved locally.
    pub(crate) proxy_resolves_targets: bool,
    pub(crate) loopback: Loopback,
}

impl Policy {
    /// The pre-send and per-redirect check: scheme, names, literals, declared hosts.
    pub(crate) fn check_url(&self, url: &Url) -> Result<Target, Blocked> {
        let host = NormalizedHost::from_url(url);
        let label = host
            .as_ref()
            .map_or_else(|| format!("{}:", url.scheme()), ToString::to_string);
        let block = |reason| Blocked {
            host: label.clone(),
            reason,
        };
        if !matches!(url.scheme(), "http" | "https") {
            return Err(block(BlockReason::Scheme));
        }
        let Some(host) = host else {
            return Err(block(BlockReason::Undeclared));
        };
        let port = url.port_or_known_default();
        if self.has_lan_exception(&host, port) {
            return Ok((host, port));
        }
        if host.is_local_name() {
            return Err(block(BlockReason::LocalName));
        }
        if let NormalizedHost::Ip(ip) = host
            && let Some(class) = self.blocked_class(ip)
        {
            return Err(block(BlockReason::Address(class)));
        }
        if !self
            .hosts
            .declared()
            .iter()
            .any(|declared| declared.matches(&host))
        {
            return Err(block(BlockReason::Undeclared));
        }
        Ok((host, port))
    }

    /// The resolver check: refuse a name if any address it resolved to is blocked.
    pub(crate) fn check_resolved(
        &self,
        host: &NormalizedHost,
        target: Option<&Target>,
        addrs: &[IpAddr],
    ) -> Result<(), Blocked> {
        if self.proxy_host.as_ref() == Some(host)
            && (self.proxy_resolves_targets || target.is_some_and(|(name, _)| name != host))
        {
            return Ok(());
        }
        let port = target
            .filter(|(name, _)| name == host)
            .and_then(|(_, port)| *port);
        let exception = self.has_lan_exception(host, port);
        match addrs
            .iter()
            .filter_map(|&ip| self.blocked_class(ip))
            .find(|class| !exception || !class.lan_exception_may_reach())
        {
            Some(class) => Err(Blocked {
                host: host.to_string(),
                reason: BlockReason::Address(class),
            }),
            None => Ok(()),
        }
    }

    fn has_lan_exception(&self, host: &NormalizedHost, port: Option<u16>) -> bool {
        self.hosts
            .lan_exceptions()
            .iter()
            .any(|exception| exception.matches(host, port))
    }

    fn blocked_class(&self, ip: IpAddr) -> Option<AddressClass> {
        classify(ip)
            .filter(|class| *class != AddressClass::Loopback || self.loopback == Loopback::Blocked)
    }
}
