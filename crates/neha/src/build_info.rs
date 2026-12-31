//! Build metadata compiled into every Neha binary.
//!
//! The values are deliberately compile-time constants or `option_env!` lookups:
//! no build script reads `.git`, so a local commit never triggers a full
//! workspace rebuild. CI and container builds inject `NEHA_BUILD_ID` and
//! `NEHA_RELEASE_CHANNEL` to identify the exact artifact.

/// The application version from the workspace manifest.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The default official release base URL used when a build does not inject
/// `NEHA_RELEASE_BASE_URL` (for example a Cloudflare R2 CDN mirror).
pub const DEFAULT_RELEASE_BASE_URL: &str = "https://github.com/suraciii/neha/releases";

/// The raw build identifier compiled into this binary, when the build set one.
const BUILD_ID_ENV: Option<&str> = option_env!("NEHA_BUILD_ID");

/// The raw release channel compiled into this binary, when the build set one.
const RELEASE_CHANNEL_ENV: Option<&str> = option_env!("NEHA_RELEASE_CHANNEL");

/// The raw release base URL compiled into this binary, when the build set one.
const RELEASE_BASE_URL_ENV: Option<&str> = option_env!("NEHA_RELEASE_BASE_URL");

/// The build identifier CI or a container build injected, when it did.
///
/// An empty or whitespace-only value is treated as absent. Local development
/// builds carry no id and are identified by [`release_channel`] as `dev`.
#[must_use]
pub fn build_id() -> Option<&'static str> {
    normalize_build_id(BUILD_ID_ENV)
}

/// The release channel of this build: `stable`, `beta`, or `dev`.
///
/// `NEHA_RELEASE_CHANNEL` wins when a release pipeline sets a recognized
/// value. Otherwise a build without a build identifier is `dev`, a version
/// carrying a `-beta` suffix is `beta`, and the remaining builds are `stable`.
#[must_use]
pub fn release_channel() -> &'static str {
    resolve_release_channel(APP_VERSION, RELEASE_CHANNEL_ENV, BUILD_ID_ENV)
}

/// Returns whether this is an official stable or beta release build.
#[must_use]
pub fn is_release_build() -> bool {
    matches!(release_channel(), "stable" | "beta")
}

/// The release base URL compiled into this binary (without a trailing slash).
///
/// Official release builds may inject `NEHA_RELEASE_BASE_URL` pointing at a
/// CDN mirror (for example `https://dl.example.com/releases`) whose path layout
/// matches GitHub Releases (`/download/v<version>/<asset>` and
/// `/latest/download/<asset>`). Unset or malformed values fail safe to
/// [`DEFAULT_RELEASE_BASE_URL`].
#[must_use]
pub fn release_base_url() -> &'static str {
    resolve_release_base_url(RELEASE_BASE_URL_ENV)
}

fn resolve_release_base_url(raw: Option<&'static str>) -> &'static str {
    let Some(candidate) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return DEFAULT_RELEASE_BASE_URL;
    };
    let trimmed = candidate.trim_end_matches('/');
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return DEFAULT_RELEASE_BASE_URL;
    };
    if rest.is_empty()
        || rest.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        || rest.contains(['@', '?', '#'])
    {
        return DEFAULT_RELEASE_BASE_URL;
    }
    let Some((host, path)) = rest.split_once('/') else {
        return DEFAULT_RELEASE_BASE_URL;
    };
    if host.is_empty() || path.is_empty() {
        return DEFAULT_RELEASE_BASE_URL;
    }
    trimmed
}

fn normalize_build_id(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|id| !id.is_empty())
}

fn resolve_release_channel(
    version: &str,
    explicit: Option<&str>,
    build_id: Option<&str>,
) -> &'static str {
    match explicit.map(str::trim).filter(|value| !value.is_empty()) {
        Some("stable") => "stable",
        Some("beta") => "beta",
        Some("dev") => "dev",
        Some(_) => "dev",
        None if normalize_build_id(build_id).is_none() => "dev",
        None if version.contains("-beta") => "beta",
        None => "stable",
    }
}

#[cfg(test)]
mod tests {
    use super::{
        APP_VERSION, DEFAULT_RELEASE_BASE_URL, build_id, is_release_build, normalize_build_id,
        release_base_url, release_channel, resolve_release_base_url, resolve_release_channel,
    };

    #[test]
    fn a_version_and_channel_are_always_available() {
        assert!(!APP_VERSION.is_empty());
        assert!(matches!(release_channel(), "stable" | "beta" | "dev"));
        assert_eq!(
            is_release_build(),
            matches!(release_channel(), "stable" | "beta"),
            "only stable and beta are release builds"
        );
    }

    #[test]
    fn a_blank_build_id_is_absent_and_surrounding_space_is_trimmed() {
        assert_eq!(normalize_build_id(None), None);
        assert_eq!(normalize_build_id(Some("")), None);
        assert_eq!(normalize_build_id(Some(" \t\n")), None);
        assert_eq!(normalize_build_id(Some(" abc123 ")), Some("abc123"));
        assert_eq!(build_id(), normalize_build_id(option_env!("NEHA_BUILD_ID")));
    }

    #[test]
    fn an_explicit_release_channel_wins() {
        assert_eq!(
            resolve_release_channel("2026.12.1", Some("stable"), None),
            "stable"
        );
        assert_eq!(
            resolve_release_channel("2026.12.1", Some(" beta "), None),
            "beta"
        );
        assert_eq!(
            resolve_release_channel("2026.12.1", Some("dev"), Some("abc123")),
            "dev"
        );
        assert_eq!(
            resolve_release_channel("2026.12.1", Some("nightly"), Some("abc123")),
            "dev",
            "an unrecognized channel fails closed to dev"
        );
    }

    #[test]
    fn a_build_without_an_explicit_channel_needs_a_build_id_to_leave_dev() {
        assert_eq!(resolve_release_channel("2026.12.1", None, None), "dev");
        assert_eq!(
            resolve_release_channel("2026.12.1", None, Some("  ")),
            "dev"
        );
        assert_eq!(
            resolve_release_channel("2026.12.1", None, Some("abc123")),
            "stable"
        );
        assert_eq!(
            resolve_release_channel("2026.12.1-beta.1", None, Some("abc123")),
            "beta"
        );
        assert_eq!(
            resolve_release_channel("2026.12.1-beta.1", Some(""), None),
            "dev",
            "a blank explicit channel is absent and leaves a build without an id in dev"
        );
        assert_eq!(
            resolve_release_channel("2026.12.1-beta.1", Some(" "), Some("abc123")),
            "beta"
        );
    }

    #[test]
    fn release_base_url_accepts_clean_https_urls_and_falls_back_otherwise() {
        assert_eq!(resolve_release_base_url(None), DEFAULT_RELEASE_BASE_URL);
        assert_eq!(
            resolve_release_base_url(Some("   ")),
            DEFAULT_RELEASE_BASE_URL
        );
        assert_eq!(
            resolve_release_base_url(Some(" https://dl.example.com/releases/// ")),
            "https://dl.example.com/releases"
        );
        for invalid in [
            "http://dl.example.com/releases",
            "https://",
            "https://dl.example.com",
            "https://dl.example.com/",
            "https:///releases",
            "https://user:pass@dl.example.com/releases",
            "https://dl.example.com/releases?foo=1",
            "https://dl.example.com/releases#frag",
            "https://dl.example.com/releases with space",
        ] {
            assert_eq!(
                resolve_release_base_url(Some(invalid)),
                DEFAULT_RELEASE_BASE_URL,
                "invalid value {invalid:?} must fail safe to the default"
            );
        }
        assert!(release_base_url().starts_with("https://"));
    }
}
