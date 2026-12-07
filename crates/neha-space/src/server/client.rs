//! Browser client files, session cookies, and request authentication.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::extract::{FromRequestParts, State};
use axum::http::header::{COOKIE, HOST, ORIGIN, USER_AGENT};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Response};
use neha::error::ErrorCode;
use sha2::{Digest, Sha256};

use crate::identity::Account;

use super::{
    ApiError, SpaceServer, is_browser_authority, path_identity, same_authority, split_authority,
};

pub(super) async fn client_file(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let host = headers.get(HOST).and_then(|value| value.to_str().ok());
    if !host.is_some_and(|host| is_browser_authority(&server, host)) {
        let port = host
            .and_then(split_authority)
            .and_then(|(_, port)| port)
            .map(|port| format!(":{port}"))
            .unwrap_or_default();
        let base = server
            .public_url
            .clone()
            .unwrap_or_else(|| format!("http://{}{}", server.browser_host, port));
        // The query rides along: a device link's code must reach the page.
        let query = uri
            .query()
            .map(|query| format!("?{query}"))
            .unwrap_or_default();
        let location = format!("{}{}{}", base.trim_end_matches('/'), uri.path(), query);
        return (StatusCode::TEMPORARY_REDIRECT, [("location", location)]).into_response();
    }
    let Some(configured) = &server.ui else {
        return ApiError::not_found("no browser client is configured").into_response();
    };
    let Ok(root) = tokio::fs::canonicalize(configured).await else {
        return ApiError::not_found("the browser client is missing").into_response();
    };
    let requested = uri.path().trim_start_matches('/');
    let requested = if requested.is_empty() {
        PathBuf::from("index.html")
    } else {
        PathBuf::from(requested)
    };
    if requested.is_absolute()
        || requested
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return ApiError::not_found("no such file").into_response();
    }

    let target = root.join(&requested);
    let target = match tokio::fs::canonicalize(&target).await {
        Ok(target) if target.starts_with(&root) && target.is_file() => target,
        _ if requested.extension().is_some() => {
            return ApiError::not_found("no such file").into_response();
        }
        _ => match tokio::fs::canonicalize(root.join("index.html")).await {
            Ok(index) if index.starts_with(&root) && index.is_file() => index,
            _ => return ApiError::not_found("the browser client is missing").into_response(),
        },
    };

    let Ok(bytes) = tokio::fs::read(&target).await else {
        return ApiError::not_found("no such file").into_response();
    };
    let content_type = content_type(&target);
    let cache = cache_control(&root, &target);
    let mut response = ([(axum::http::header::CONTENT_TYPE, content_type)], bytes).into_response();
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static(cache));
    response
}

/// Returns the client build identity named by the served entry point.
pub(crate) fn release_from_html(html: &str) -> Option<String> {
    let mut remaining = html;
    while let Some(start) = remaining.find('<') {
        remaining = &remaining[start + 1..];
        let Some(end) = tag_end(remaining) else {
            break;
        };
        let tag = &remaining[..end];
        remaining = &remaining[end + 1..];
        let name_end = tag
            .find(|character: char| character.is_ascii_whitespace() || character == '/')
            .unwrap_or(tag.len());
        if !tag[..name_end].eq_ignore_ascii_case("meta") {
            continue;
        }
        let attributes = &tag[name_end..];
        if attribute_value(attributes, "name") != Some("neha-build") {
            continue;
        }
        let release = attribute_value(attributes, "content")?.trim();
        return (!release.is_empty()).then(|| release.to_owned());
    }
    None
}

fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    for (index, character) in tag.char_indices() {
        if character == '\'' || character == '"' {
            if quote == Some(character) {
                quote = None;
            } else if quote.is_none() {
                quote = Some(character);
            }
        } else if character == '>' && quote.is_none() {
            return Some(index);
        }
    }
    None
}

fn attribute_value<'a>(attributes: &'a str, wanted: &str) -> Option<&'a str> {
    let bytes = attributes.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        while index < bytes.len() && (bytes[index].is_ascii_whitespace() || bytes[index] == b'/') {
            index += 1;
        }
        if index == bytes.len() {
            break;
        }
        let start = index;
        while index < bytes.len() && !bytes[index].is_ascii_whitespace() && bytes[index] != b'=' {
            index += 1;
        }
        let name = &attributes[start..index];
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index == bytes.len() || bytes[index] != b'=' {
            continue;
        }
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        let value = if index < bytes.len() && matches!(bytes[index], b'\'' | b'"') {
            let quote = bytes[index];
            index += 1;
            let start = index;
            while index < bytes.len() && bytes[index] != quote {
                index += 1;
            }
            if index == bytes.len() {
                return None;
            }
            let value = &attributes[start..index];
            index += 1;
            value
        } else {
            let start = index;
            while index < bytes.len() && !bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            &attributes[start..index]
        };
        if name.eq_ignore_ascii_case(wanted) {
            return Some(value);
        }
    }
    None
}

/// Resolves the client entry point behind the configured directory.
///
/// The greeting and the recovery route read the same artifact the static
/// handler serves, so both resolve it the same way: canonicalize the root,
/// canonicalize index.html, and keep it inside the root.
async fn served_index(ui: &Path) -> Option<PathBuf> {
    let root = tokio::fs::canonicalize(ui).await.ok()?;
    let index = tokio::fs::canonicalize(root.join("index.html"))
        .await
        .ok()?;
    (index.starts_with(&root) && index.is_file()).then_some(index)
}

impl SpaceServer {
    /// Reads the build identity in the client entry point currently served.
    pub(crate) async fn client_release(&self) -> Option<String> {
        let index = served_index(self.ui.as_deref()?).await?;
        let html = tokio::fs::read_to_string(index).await.ok()?;
        release_from_html(&html)
    }
}

/// Serves the client entry point under /api, where the worker never answers.
///
/// A page whose build the Space no longer matches cannot trust the shell cache:
/// the cached navigation may still open the old build. This route reads the
/// entry point currently served and lets the page verify it before leaving the
/// one it runs. The app replaces the recovery path with the reader's route.
pub(super) async fn shell_recovery(State(server): State<Arc<SpaceServer>>) -> Response {
    let Some(ui) = server.ui.as_deref() else {
        return ApiError::not_found("no browser client is configured").into_response();
    };
    let Some(index) = served_index(ui).await else {
        return ApiError::not_found("the browser client is missing").into_response();
    };
    let Ok(bytes) = tokio::fs::read(&index).await else {
        return ApiError::not_found("the browser client is missing").into_response();
    };
    Html(bytes).into_response()
}

/// Returns how long a browser may keep a served client file.
pub(crate) fn cache_control(root: &Path, target: &Path) -> &'static str {
    let relative = target.strip_prefix(root).unwrap_or(target);
    if relative.starts_with("assets") {
        // Vite names every built asset after its content.
        "public, max-age=31536000, immutable"
    } else if relative.starts_with("fonts") {
        "public, max-age=604800"
    } else if relative.starts_with("icons") {
        "public, max-age=86400"
    } else {
        // The entry point, the worker, and the manifest name the next build.
        "no-cache"
    }
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("json") | Some("map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

pub(super) async fn invite_page() -> Html<&'static str> {
    Html(
        "<!doctype html><title>Neha invitation</title>\
         <p>This link admits one User to the Space. Open it in the browser client,\
         or run <code>neha join &lt;this URL&gt;</code> in a terminal; the Space's\
         first User becomes its Space Owner and an invited User joins as a Member.",
    )
}

pub(super) fn session_cookie_name(home: &Path) -> String {
    let digest = Sha256::digest(path_identity(home));
    let suffix: String = digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("neha_session_{suffix}")
}

/// Names the cookie one Space's browser sessions use.
///
/// A hosted Space over HTTPS takes the `__Host-` prefix so no sibling host can
/// set it; any other hosted Space names itself, and a local Space keeps the
/// name its home derives.
pub(super) fn session_cookie_name_for(
    home: &crate::home::Home,
    auth_mode: &super::AuthMode,
) -> String {
    if let Some((space_id, auth)) = auth_mode.delegated() {
        return auth.session_cookie_name(space_id);
    }
    session_cookie_name(home.root())
}

/// Returns whether a path names a built client asset rather than a page.
pub(crate) fn page_asset(path: &str) -> bool {
    path == "/index.html"
        || path.starts_with("/assets/")
        || path.starts_with("/fonts/")
        || path.starts_with("/icons/")
        || path == "/theme-boot.js"
        || path == "/manifest.webmanifest"
        || path == "/sw.js"
        || path.ends_with(".css")
        || path.ends_with(".js")
        || path.ends_with(".woff2")
        || path.ends_with(".png")
        || path.ends_with(".svg")
        || path.ends_with(".ico")
}

pub(super) fn browser_request(server: &SpaceServer, headers: &HeaderMap) -> bool {
    let origin = headers.get(ORIGIN).and_then(|value| value.to_str().ok());
    let host = headers.get(HOST).and_then(|value| value.to_str().ok());
    origin.is_some_and(|origin| {
        host.is_some_and(|host| {
            is_browser_authority(server, host)
                && same_authority(origin, host, server.browser_scheme())
        })
    })
}

/// Names the session a join or sign-in makes.
///
/// A browser names its own kind and the family its user agent reports; a CLI
/// sends the kind and machine name it knows. Neither records an address.
pub(super) fn session_client(
    browser: bool,
    headers: &HeaderMap,
    kind: Option<&str>,
    name: Option<&str>,
) -> crate::identity::SessionClient {
    if browser {
        return crate::identity::SessionClient::new("browser", &browser_name(headers));
    }
    match (kind, name) {
        (Some(kind), name) => crate::identity::SessionClient::new(kind, name.unwrap_or("")),
        (None, _) => crate::identity::SessionClient::default(),
    }
}

/// Returns the browser family a user agent names, within the width a session
/// list shows.
fn browser_name(headers: &HeaderMap) -> String {
    let agent = headers
        .get(USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let family = if agent.contains("Firefox") {
        "Firefox"
    } else if agent.contains("Edg/") {
        "Edge"
    } else if agent.contains("Chrome") {
        "Chrome"
    } else if agent.contains("Safari") {
        "Safari"
    } else {
        "Browser"
    };

    family.to_owned()
}

/// Returns the account a browser request's session cookie names, when it
/// carries one.
///
/// The session cookie is first-party and `SameSite=Strict`; a browser sends it
/// on a same-site top-level navigation, which is what `window.open` from one
/// of this Space's pages is. Like [`Authed`], the cookie is read only when the
/// Host names the Space's own browser hostname, so another site cannot borrow
/// the session.
pub(super) async fn browser_session(server: &SpaceServer, headers: &HeaderMap) -> Option<Account> {
    let browser_host = headers
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .and_then(split_authority)
        .is_some_and(|(host, _)| host.eq_ignore_ascii_case(&server.browser_host));
    if !browser_host {
        return None;
    }
    let token = cookie_token(headers, &server.session_cookie)?;
    server
        .authenticate_token(token)
        .await
        .ok()
        .flatten()
        .map(|authenticated| authenticated.account)
}

/// An authenticated account.
pub struct Authed {
    /// The account the request's token belongs to.
    pub account: Account,
    /// The session that signed the request in.
    pub session: crate::identity::Session,
}

impl FromRequestParts<Arc<SpaceServer>> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        server: &Arc<SpaceServer>,
    ) -> Result<Self, Self::Rejection> {
        let token = match crate::credentials::request_credential(&parts.headers) {
            Ok(Some(token)) => token,
            Ok(None) => {
                let browser_host = parts
                    .headers
                    .get(HOST)
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|host| is_browser_authority(server, host));
                browser_host
                    .then(|| cookie_token(&parts.headers, &server.session_cookie))
                    .flatten()
                    .ok_or_else(|| {
                        ApiError::new(
                            StatusCode::UNAUTHORIZED,
                            ErrorCode::Unauthorized,
                            "a session token is required",
                        )
                    })?
            }
            Err(()) => {
                return Err(ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    ErrorCode::Unauthorized,
                    "the Authorization header is not valid",
                ));
            }
        };
        let authenticated = server.authenticate_token(token).await?.ok_or_else(|| {
            ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthorized,
                "the token is not valid",
            )
        })?;

        Ok(Self {
            account: authenticated.account,
            session: authenticated.session,
        })
    }
}

pub(super) fn cookie_token<'a>(headers: &'a HeaderMap, cookie_name: &str) -> Option<&'a str> {
    let cookies = headers.get(COOKIE)?.to_str().ok()?;
    cookies.split(';').find_map(|cookie| {
        let (name, value) = cookie.trim().split_once('=')?;
        (name == cookie_name).then_some(value)
    })
}

/// Returns a valid bearer credential for token-only routes.
pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    crate::credentials::request_credential(headers)
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::release_from_html;

    #[test]
    fn release_from_html_reads_either_attribute_order_and_quote_style() {
        for html in [
            r#"<meta name="neha-build" content=" neha-123 ">"#,
            r#"<meta name='neha-build' content='neha-123'>"#,
            r#"<meta content="neha-123" name="neha-build">"#,
            r#"<meta content='neha-123' name='neha-build'>"#,
        ] {
            assert_eq!(release_from_html(html).as_deref(), Some("neha-123"));
        }
    }

    #[test]
    fn release_from_html_is_absent_without_the_meta() {
        assert_eq!(
            release_from_html("<!doctype html><title>Neha</title>"),
            None
        );
    }

    #[test]
    fn release_from_html_ignores_an_empty_build_identity() {
        assert_eq!(
            release_from_html(r#"<meta name="neha-build" content="  ">"#),
            None
        );
    }

    #[test]
    fn release_from_html_ignores_an_unrelated_meta() {
        assert_eq!(
            release_from_html(r##"<meta name="theme-color" content="#ffffff">"##),
            None
        );
    }
}
