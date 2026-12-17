//! The public suffix table and registrable-domain rules shared by discovery
//! and the public directory.
//!
//! Discovery reads a remote MCP server's homepage on its registrable domain
//! (`eTLD+1`) and allows a homepage redirect only within the same site; the
//! public directory trusts a catalog URL only when its host is on the
//! catalog's own domain. Both rules need the same answer to "which part of
//! this host is the publisher's domain?" — one table here serves both, so the
//! two cannot disagree about a shared hosting suffix like `workers.dev` or a
//! second-level country registry like `co.uk`.
//!
//! The table is deliberately small and local: no third-party list is fetched.
//! It holds the multi-label public and private suffixes this build knows.
//! Every other host has a one-label suffix. Local-only names (`localhost`,
//! `*.localhost`, `*.local`, `*.internal`) are not public sites at all.

use std::net::IpAddr;

/// Returns the registrable domain (`eTLD+1`) of one host name.
///
/// IP literals, single-label names, local-only names, names that are
/// themselves a public suffix, and invalid DNS labels have none.
pub(crate) fn registrable_domain(host: &str) -> Option<String> {
    let host = normalize_host(host);
    if host.is_empty() || host.parse::<IpAddr>().is_ok() || !host.contains('.') || local_host(&host)
    {
        return None;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.iter().any(|label| !valid_dns_label(label)) {
        return None;
    }
    if !labels
        .last()
        .is_some_and(|tld| tld.chars().any(|character| character.is_ascii_alphabetic()))
    {
        return None;
    }
    let suffix_len = public_suffix_len(&labels);
    if labels.len() <= suffix_len {
        return None;
    }
    Some(labels[labels.len() - suffix_len - 1..].join("."))
}

/// The site two hosts belong to, for the same-site redirect rule.
///
/// A public host is its registrable domain; a loopback, IP, or single-label
/// host is itself. A host that is neither public nor explicitly local has no
/// site.
pub(crate) fn site_of(host: &str) -> Option<String> {
    let host = normalize_host(host);
    if host.is_empty() {
        return None;
    }
    if let Some(domain) = registrable_domain(&host) {
        return Some(domain);
    }
    if host.parse::<IpAddr>().is_ok() || host == "localhost" || !host.contains('.') {
        return Some(host);
    }
    None
}

/// Whether the text is a syntactically valid public DNS domain of at least two
/// labels, not an IP literal and not a local-only name.
///
/// A shared or public suffix (`co.uk`, `workers.dev`, `github.io`) is a
/// syntactically valid domain; callers that need a publisher's domain also
/// check [`is_public_suffix`].
pub(crate) fn valid_domain(domain: &str) -> bool {
    let domain = normalize_host(domain);
    if domain.is_empty()
        || !domain.contains('.')
        || domain.parse::<IpAddr>().is_ok()
        || local_host(&domain)
    {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    labels.iter().all(|label| valid_dns_label(label))
        && labels.last().is_some_and(|tld| {
            tld.len() >= 2 && tld.chars().any(|character| character.is_ascii_alphabetic())
        })
}

/// Whether the host is itself a public or shared hosting suffix rather than a
/// domain one publisher owns.
///
/// `co.uk`, `workers.dev`, `run.app`, `up.railway.app`, and `localhost` are
/// suffixes; `example.co.uk` and `foo.workers.dev` are registrable domains.
pub(crate) fn is_public_suffix(host: &str) -> bool {
    let host = normalize_host(host);
    if host.is_empty() || host.parse::<IpAddr>().is_ok() {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.iter().any(|label| !valid_dns_label(label)) {
        return false;
    }
    labels.len() == public_suffix_len(&labels)
}

/// Whether the host names the local machine or a private name.
///
/// `localhost`, `*.localhost`, `*.local`, and `*.internal` are reserved for
/// local networks; no public document may point a Space at one and no public
/// directory may treat one as a publisher's domain.
pub(crate) fn local_host(host: &str) -> bool {
    let host = normalize_host(host);
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "local"
        || host.ends_with(".local")
        || host == "internal"
        || host.ends_with(".internal")
}

/// Whether the label is one DNS label.
pub(crate) fn valid_dns_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && !label.starts_with('-')
        && !label.ends_with('-')
}

/// The length in labels of the public suffix ending `labels`.
///
/// The table holds two- and three-label public suffixes and the shared
/// hosting suffixes a remote MCP endpoint commonly lives under. The longest
/// matching suffix wins, so one host cannot match a shorter suffix nested in a
/// longer one. Every other host has a one-label suffix.
pub(crate) fn public_suffix_len(labels: &[&str]) -> usize {
    for length in (2..=labels.len().min(MAX_SUFFIX_LABELS)).rev() {
        let suffix = labels[labels.len() - length..].join(".");
        if PUBLIC_SUFFIXES.contains(&suffix.as_str()) {
            return length;
        }
    }
    1
}

/// The deepest public suffix in [`PUBLIC_SUFFIXES`].
const MAX_SUFFIX_LABELS: usize = 3;

/// Trims host spelling that does not change the host: brackets around an IPv6
/// literal, a trailing DNS root dot, and ASCII case.
fn normalize_host(host: &str) -> String {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

/// The multi-label public suffixes and shared hosting suffixes this build
/// knows. A suffix outside the list is treated as its last label.
const PUBLIC_SUFFIXES: &[&str] = &[
    // Shared hosting and platform suffixes. A tenant under one of these is its
    // own publisher; the suffix itself names no single publisher.
    "appspot.com",
    "azurecontainerapps.io",
    "azurewebsites.net",
    "cloudfront.net",
    "deno.dev",
    "fly.dev",
    "github.io",
    "gitlab.io",
    "herokuapp.com",
    "hf.space",
    "modal.run",
    "netlify.app",
    "ngrok.app",
    "ngrok.io",
    "on.aws",
    "ondigitalocean.app",
    "onrender.com",
    "pages.dev",
    "railway.app",
    "replit.app",
    "run.app",
    "trycloudflare.com",
    "up.railway.app",
    "vercel.app",
    "web.app",
    "workers.dev",
    // Country-code second-level registries.
    "ac.jp",
    "ac.uk",
    "co.id",
    "co.il",
    "co.in",
    "co.jp",
    "co.kr",
    "co.nz",
    "co.th",
    "co.uk",
    "co.za",
    "com.ar",
    "com.au",
    "com.br",
    "com.cn",
    "com.co",
    "com.hk",
    "com.mx",
    "com.my",
    "com.ph",
    "com.sg",
    "com.tr",
    "com.tw",
    "com.ua",
    "com.vn",
    "edu.au",
    "edu.cn",
    "go.jp",
    "gov.au",
    "gov.cn",
    "gov.uk",
    "ne.jp",
    "net.au",
    "net.cn",
    "net.nz",
    "net.uk",
    "or.jp",
    "org.au",
    "org.cn",
    "org.uk",
];

#[cfg(test)]
mod tests {
    use super::{is_public_suffix, local_host, registrable_domain, site_of, valid_domain};

    #[test]
    fn registrable_domains_respect_the_public_and_shared_suffixes() {
        for (host, expected) in [
            ("mcp.draw.io", Some("draw.io")),
            ("a.b.example.co.uk", Some("example.co.uk")),
            (
                "tldraw-mcp-app.tldraw.workers.dev",
                Some("tldraw.workers.dev"),
            ),
            ("svc-abc123.run.app", Some("svc-abc123.run.app")),
            ("myapp.up.railway.app", Some("myapp.up.railway.app")),
            ("mcp.example.on.aws", Some("example.on.aws")),
            ("space.hf.space", Some("space.hf.space")),
            (
                "api.azurecontainerapps.io",
                Some("api.azurecontainerapps.io"),
            ),
            ("app.ondigitalocean.app", Some("app.ondigitalocean.app")),
            ("x.pages.dev", Some("x.pages.dev")),
            ("x.vercel.app", Some("x.vercel.app")),
            ("x.netlify.app", Some("x.netlify.app")),
            ("x.github.io", Some("x.github.io")),
            ("a.b.edu.cn", Some("b.edu.cn")),
            ("x.org.cn", Some("x.org.cn")),
            ("x.net.cn", Some("x.net.cn")),
            ("x.gov.cn", Some("x.gov.cn")),
            ("x.or.jp", Some("x.or.jp")),
            ("x.net.uk", Some("x.net.uk")),
            ("x.edu.au", Some("x.edu.au")),
            ("mcp.example.com.", Some("example.com")),
            // A suffix names no publisher domain itself.
            ("co.uk", None),
            ("workers.dev", None),
            ("run.app", None),
            ("up.railway.app", None),
            ("railway.app", None),
            ("github.io", None),
            ("localhost", None),
            ("foo.localhost", None),
            ("foo.local", None),
            ("foo.internal", None),
            ("127.0.0.1", None),
            ("[::1]", None),
            ("single", None),
        ] {
            assert_eq!(registrable_domain(host).as_deref(), expected, "{host}");
        }
    }

    #[test]
    fn public_suffixes_are_recognised_only_as_whole_hosts() {
        for host in [
            "co.uk",
            "workers.dev",
            "pages.dev",
            "run.app",
            "up.railway.app",
            "railway.app",
            "github.io",
            "on.aws",
            "hf.space",
            "edu.cn",
            "or.jp",
            "net.uk",
            "edu.au",
            "localhost",
        ] {
            assert!(is_public_suffix(host), "{host}");
        }
        for host in [
            "example.co.uk",
            "foo.workers.dev",
            "svc.run.app",
            "app.up.railway.app",
            "foo.github.io",
            "example.com",
            "foo.localhost",
            "127.0.0.1",
        ] {
            assert!(!is_public_suffix(host), "{host}");
        }
    }

    #[test]
    fn local_names_are_not_public_domains() {
        for host in [
            "localhost",
            "a.localhost",
            "printer.local",
            "db.internal",
            "local",
        ] {
            assert!(local_host(host), "{host}");
            assert!(!valid_domain(host), "{host}");
        }
        for host in ["example.com", "example.co.uk", "foo.workers.dev"] {
            assert!(valid_domain(host), "{host}");
        }
        assert!(!valid_domain("127.0.0.1"));
        assert!(!valid_domain("localhost."));
        assert!(!valid_domain("example"));
        assert_eq!(
            site_of("a.b.example.co.uk").as_deref(),
            Some("example.co.uk")
        );
        assert_eq!(site_of("127.0.0.1").as_deref(), Some("127.0.0.1"));
        assert_eq!(site_of("localhost").as_deref(), Some("localhost"));
    }
}
