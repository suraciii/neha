//! Browser client files, session cookies, and request authentication.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::extract::{FromRequestParts, State};
use axum::http::header::{CACHE_CONTROL, COOKIE, ETAG, HOST, ORIGIN, VARY};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Response};
use neha::error::ErrorCode;
use sha2::{Digest as _, Sha256};

use crate::identity::Account;

use super::{ApiError, SpaceServer, browser_origin, resolve, same_authority, split_authority};

pub(super) async fn client_file(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let host = headers.get(HOST).and_then(|value| value.to_str().ok());
    if !host.is_some_and(|host| browser_origin(&server, host).is_some()) {
        let port = host
            .and_then(split_authority)
            .and_then(|(_, port)| port)
            .map(|port| format!(":{port}"))
            .unwrap_or_default();
        // A loopback alias redirects to this Space's stable browser origin so
        // the page and its cookie share one host; a request for a foreign Host
        // never reaches this branch (the guard refuses it first).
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
    // A Space origin never serves the Console's entry files: only the Control
    // Plane's origin renders the Console. A bookmark from an earlier build
    // returns to this Space instead of opening a belted renderer.
    if matches!(
        uri.path().trim_start_matches('/'),
        "console.html" | "host.html"
    ) {
        return (StatusCode::TEMPORARY_REDIRECT, [("location", "/")]).into_response();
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

    let Ok(mut bytes) = tokio::fs::read(&target).await else {
        return ApiError::not_found("no such file").into_response();
    };
    let content_type = content_type(&target);
    let entry_point = target.file_name().is_some_and(|name| name == "index.html");
    let manifest = target
        .file_name()
        .is_some_and(|name| name == "manifest.webmanifest");
    // The home-screen title and manifest name are the signed-in Space's name,
    // so no shared cache may hand one reader's answer to another. The static
    // files keep the `"Neha"` fallback for every other caller.
    let cache = if entry_point || manifest {
        "private, no-cache"
    } else {
        cache_control(&root, &target)
    };
    if (entry_point || manifest)
        && let Some(name) = authenticated_pwa_space_name(&server, &headers).await
    {
        if entry_point {
            if let Ok(html) = std::str::from_utf8(&bytes) {
                bytes = pwa_titled_html(html, &name).into_bytes();
            }
        } else {
            bytes = pwa_named_manifest(&bytes, &name);
        }
    }
    let etag = content_etag(&bytes);
    let mut response = if super::files::if_none_match(&headers, &etag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        ([(axum::http::header::CONTENT_TYPE, content_type)], bytes).into_response()
    };
    response.headers_mut().insert(ETAG, etag);
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static(cache));
    if entry_point || manifest {
        response
            .headers_mut()
            .insert(VARY, HeaderValue::from_static("Cookie"));
    }
    response
}

/// Returns a deterministic strong ETag for served static client bytes.
///
/// Computed from the final response bytes (after any per-Space HTML or
/// manifest rewriting) so sign-in, sign-out, or a Space rename invalidates a
/// conditional `304` cleanly across replicas.
#[doc(hidden)]
pub fn content_etag(bytes: &[u8]) -> HeaderValue {
    use std::fmt::Write as _;
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2 + 2);
    hex.push('"');
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex.push('"');
    HeaderValue::from_str(&hex).expect("hex sha256 ETag is valid ASCII")
}

/// Returns the name a signed-in member reads as this Space's own name.
///
/// The check runs before any name is read: no session cookie, an invalid
/// cookie, or a session from another Space yields `None`, and the caller keeps
/// the static `"Neha"` fallback instead of leaking a Space name to a visitor.
async fn authenticated_pwa_space_name(server: &SpaceServer, headers: &HeaderMap) -> Option<String> {
    browser_session(server, headers).await?;
    let name = server
        .authority
        .space_name(&server.space_id)
        .await
        .ok()
        .flatten()?;
    let cleaned: String = name
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bounded: String = trimmed.chars().take(64).collect();
    let bounded = bounded.trim_end();
    (!bounded.is_empty()).then(|| bounded.to_owned())
}

/// Escapes a value for both HTML text and a double-quoted attribute.
pub(super) fn escape_html(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

/// Rewrites the home-screen title meta tag and the document title in the
/// Space shell with one HTML-escaped Space name.
///
/// A comment and the raw text of a `script` or `style` element are content,
/// not markup: a `<title>` or `<meta>` inside either reaches the browser as
/// it was written. One that never closes hides the rest of the document from
/// a browser, so the rest is left as it is too.
fn pwa_titled_html(html: &str, name: &str) -> String {
    let escaped = escape_html(name);
    let mut output = String::with_capacity(html.len() + escaped.len());
    // `cursor` is the first byte not copied yet; `scan` walks the tags so an
    // untouched tag never drops the markup between two replaced ones.
    let mut cursor = 0;
    let mut scan = 0;
    let mut titled = false;
    while let Some(relative) = html[scan..].find('<') {
        let start = scan + relative;
        // A comment may hold quotes and `>` that would mislead `tag_end`.
        if html[start + 1..].starts_with("!--") {
            let Some(close) = html[start + 4..].find("-->") else {
                break;
            };
            scan = start + 4 + close + "-->".len();
            continue;
        }
        let Some(end) = tag_end(&html[start + 1..]) else {
            break;
        };
        let end = start + 1 + end;
        let tag = &html[start + 1..end];
        let name_end = tag
            .find(|character: char| character.is_ascii_whitespace() || character == '/')
            .unwrap_or(tag.len());
        let tag_name = &tag[..name_end];
        if tag_name.eq_ignore_ascii_case("meta") {
            let attributes = &tag[name_end..];
            if attribute_value(attributes, "name") == Some("apple-mobile-web-app-title") {
                output.push_str(&html[cursor..start]);
                output.push_str("<meta name=\"apple-mobile-web-app-title\" content=\"");
                output.push_str(&escaped);
                output.push_str("\" />");
                cursor = end + 1;
                scan = cursor;
                continue;
            }
        } else if tag_name.eq_ignore_ascii_case("title") && !titled {
            let content_start = end + 1;
            if let Some(close) = html[content_start..].find("</title>") {
                output.push_str(&html[cursor..start]);
                output.push_str("<title>");
                output.push_str(&escaped);
                output.push_str("</title>");
                cursor = content_start + close + "</title>".len();
                scan = cursor;
                titled = true;
                continue;
            }
        } else if let Some(closing) = raw_text_closing(tag_name) {
            let Some(close) = raw_text_end(html, end + 1, closing) else {
                break;
            };
            scan = close;
            continue;
        }
        scan = end + 1;
    }
    output.push_str(&html[cursor..]);
    output
}

/// Returns the opening of the closing tag of the element whose text a browser
/// never reads as markup, or `None` for any other tag name.
fn raw_text_closing(tag_name: &str) -> Option<&'static [u8]> {
    if tag_name.eq_ignore_ascii_case("script") {
        Some(b"</script")
    } else if tag_name.eq_ignore_ascii_case("style") {
        Some(b"</style")
    } else {
        None
    }
}

/// Returns the byte just past the closing tag that ends the raw text starting
/// at `content_start`, matched without regard to case as a browser does, or
/// `None` when the document ends first.
fn raw_text_end(html: &str, content_start: usize, closing: &[u8]) -> Option<usize> {
    let body = &html.as_bytes()[content_start..];
    let mut from = 0;
    while let Some(relative) = body[from..]
        .windows(closing.len())
        .position(|window| window.eq_ignore_ascii_case(closing))
    {
        let close = from + relative;
        let after = &body[close + closing.len()..];
        // `</scriptx>` is text, not a closing tag.
        if after
            .first()
            .is_none_or(|byte| byte.is_ascii_whitespace() || matches!(byte, b'/' | b'>'))
        {
            let close = content_start + close;
            return Some(close + html[close..].find('>')? + 1);
        }
        from = close + 1;
    }
    None
}

/// Rewrites the manifest's `name` and `short_name` through `serde_json`, so
/// any character in a Space name stays valid JSON.
fn pwa_named_manifest(body: &[u8], name: &str) -> Vec<u8> {
    let Ok(mut manifest) = serde_json::from_slice::<serde_json::Value>(body) else {
        return body.to_vec();
    };
    let Some(object) = manifest.as_object_mut() else {
        return body.to_vec();
    };
    object.insert(
        "name".to_owned(),
        serde_json::Value::String(name.to_owned()),
    );
    object.insert(
        "short_name".to_owned(),
        serde_json::Value::String(name.to_owned()),
    );
    serde_json::to_vec(&manifest).unwrap_or_else(|_| body.to_vec())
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
    ///
    /// The resolved entry path and parsed identity are cached until the file's
    /// mtime or length changes, so the WS Hello path does not canonicalize the
    /// UI root twice and read `index.html` on every request.
    pub(crate) async fn client_release(&self) -> Option<String> {
        let ui = self.ui.as_deref()?;
        let mut cache = self.client_release_cache.lock().await;
        cache.read(ui).await
    }
}

/// Caches the served entry point's build identity by mtime and length.
#[derive(Default)]
pub(super) struct ClientReleaseCache {
    entry: Option<ClientReleaseEntry>,
}

struct ClientReleaseEntry {
    index: PathBuf,
    modified: Option<std::time::SystemTime>,
    len: u64,
    release: Option<String>,
}

impl ClientReleaseCache {
    /// Reads the current entry point's build identity, reusing the cached
    /// answer while the resolved file still has the same mtime and length.
    pub(super) async fn read(&mut self, ui: &Path) -> Option<String> {
        if let Some(entry) = &self.entry
            && let Ok(metadata) = tokio::fs::metadata(&entry.index).await
            && metadata.is_file()
            && metadata.modified().ok() == entry.modified
            && metadata.len() == entry.len
        {
            return entry.release.clone();
        }
        let Some(index) = served_index(ui).await else {
            self.entry = None;
            return None;
        };
        let Ok(metadata) = tokio::fs::metadata(&index).await else {
            self.entry = None;
            return None;
        };
        if !metadata.is_file() {
            self.entry = None;
            return None;
        }
        let Ok(html) = tokio::fs::read_to_string(&index).await else {
            self.entry = None;
            return None;
        };
        let release = release_from_html(&html);
        self.entry = Some(ClientReleaseEntry {
            index,
            modified: metadata.modified().ok(),
            len: metadata.len(),
            release: release.clone(),
        });
        release
    }
}

/// Serves the client entry point under /api, where the worker never answers.
///
/// A page whose build the Space no longer matches cannot trust the shell cache:
/// the cached navigation may still open the old build. This route reads the
/// entry point currently served and lets the page verify it before leaving the
/// one it runs. The app replaces the recovery path with the reader's route.
pub(super) async fn shell_recovery(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
) -> Response {
    let Some(ui) = server.ui.as_deref() else {
        return ApiError::not_found("no browser client is configured").into_response();
    };
    let Some(index) = served_index(ui).await else {
        return ApiError::not_found("the browser client is missing").into_response();
    };
    let Ok(mut bytes) = tokio::fs::read(&index).await else {
        return ApiError::not_found("the browser client is missing").into_response();
    };
    if let Some(name) = authenticated_pwa_space_name(&server, &headers).await
        && let Ok(html) = std::str::from_utf8(&bytes)
    {
        bytes = pwa_titled_html(html, &name).into_bytes();
    }
    // The route names the build served right now, so a stored answer would
    // send the next recovery back to the build it was meant to leave.
    let mut response = Html(bytes).into_response();
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
        .headers_mut()
        .insert(VARY, HeaderValue::from_static("Cookie"));
    response
}

/// Returns how long a browser may keep a served client file.
#[doc(hidden)]
pub fn cache_control(root: &Path, target: &Path) -> &'static str {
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
            resolve(server, host).is_some_and(|resolved| {
                resolved.is_browser() && same_authority(origin, host, resolved.scheme)
            })
        })
    })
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
    let host = headers.get(HOST).and_then(|value| value.to_str().ok());
    let origin = host.and_then(|host| browser_origin(server, host))?;
    let token = cookie_token(headers, &origin.cookie_name)?;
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
        let token = match neha_net::credentials::request_credential(&parts.headers) {
            Ok(Some(token)) => token,
            Ok(None) => {
                let origin = parts
                    .headers
                    .get(HOST)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|host| browser_origin(server, host));
                origin
                    .and_then(|origin| cookie_token(&parts.headers, &origin.cookie_name))
                    .ok_or_else(|| {
                        ApiError::new(
                            StatusCode::UNAUTHORIZED,
                            ErrorCode::Unauthorized,
                            "a session token is required",
                        )
                    })?
            }
            Err(_) => {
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
    neha_net::credentials::request_credential(headers)
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::{ClientReleaseCache, pwa_named_manifest, pwa_titled_html, release_from_html};

    #[test]
    fn pwa_titled_html_replaces_only_the_title_meta_and_title() {
        let html = r#"<!doctype html><html><head><meta name="apple-mobile-web-app-title" content="Neha" /><title>Neha</title><meta name="neha-build" content="build-42"></head><body><div id="root"></div></body></html>"#;
        let name = r#"A & B <"Test">'s Mac"#;
        let output = pwa_titled_html(html, name);
        assert!(
            output.contains(
                r#"<meta name="apple-mobile-web-app-title" content="A &amp; B &lt;&quot;Test&quot;&gt;&#39;s Mac" />"#
            ),
            "{output}"
        );
        assert!(
            output.contains("<title>A &amp; B &lt;&quot;Test&quot;&gt;&#39;s Mac</title>"),
            "{output}"
        );
        assert!(
            output.contains(r#"<meta name="neha-build" content="build-42">"#),
            "the rest of the document must stay intact: {output}"
        );
        assert!(
            output.contains(r#"<body><div id="root"></div></body></html>"#),
            "the body must stay intact: {output}"
        );
        assert!(!output.contains("Neha"), "{output}");
    }

    #[test]
    fn pwa_titled_html_leaves_a_comment_as_it_was_written() {
        let html = r#"<!doctype html><head><!-- <meta name="apple-mobile-web-app-title" content="Fake"> <title>Fake</title> --><meta name="apple-mobile-web-app-title" content="Neha" /><title>Neha</title><meta name="neha-build" content="build-42"></head>"#;
        let output = pwa_titled_html(html, "Studio");
        assert_eq!(
            output,
            r#"<!doctype html><head><!-- <meta name="apple-mobile-web-app-title" content="Fake"> <title>Fake</title> --><meta name="apple-mobile-web-app-title" content="Studio" /><title>Studio</title><meta name="neha-build" content="build-42"></head>"#
        );
    }

    #[test]
    fn pwa_titled_html_leaves_script_and_style_text_as_it_was_written() {
        let html = r#"<!doctype html><head><script>const title = "<title>Fake</title><meta name=\"apple-mobile-web-app-title\" content=\"Fake\">"; const not_a_close = "</scriptx>";</script><title>Neha</title><SCRIPT TYPE="module">const title = '<title>Fake</title>';</SCRIPT><meta name="apple-mobile-web-app-title" content="Neha" /><style>/* <title>Fake</title> */ a[title="</style"]::after { content: "<title>Fake</title>" }</style><meta name="neha-build" content="build-42"></head>"#;
        let output = pwa_titled_html(html, "Studio");
        assert_eq!(
            output,
            r#"<!doctype html><head><script>const title = "<title>Fake</title><meta name=\"apple-mobile-web-app-title\" content=\"Fake\">"; const not_a_close = "</scriptx>";</script><title>Studio</title><SCRIPT TYPE="module">const title = '<title>Fake</title>';</SCRIPT><meta name="apple-mobile-web-app-title" content="Studio" /><style>/* <title>Fake</title> */ a[title="</style"]::after { content: "<title>Fake</title>" }</style><meta name="neha-build" content="build-42"></head>"#
        );
    }

    #[test]
    fn pwa_titled_html_stops_at_an_unterminated_comment_or_raw_text() {
        for html in [
            r#"<!doctype html><head><!-- <title>Fake</title><title>Neha</title>"#,
            r#"<!doctype html><head><script>const title = "<title>Neha</title>"#,
            r#"<!doctype html><head><style>a::after { content: "</style""#,
        ] {
            assert_eq!(pwa_titled_html(html, "Studio"), html);
        }
    }

    #[test]
    fn pwa_named_manifest_returns_what_is_not_a_json_object_as_it_was_read() {
        for body in ["not json", "[]", "null", "\"Neha\""] {
            assert_eq!(
                pwa_named_manifest(body.as_bytes(), "Studio"),
                body.as_bytes()
            );
        }
    }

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

    #[tokio::test]
    async fn client_release_cache_refreshes_when_the_entry_point_changes() {
        let ui = tempfile::tempdir().unwrap();
        let index = ui.path().join("index.html");
        std::fs::write(
            &index,
            r#"<!doctype html><meta name="neha-build" content="build-one">"#,
        )
        .unwrap();
        let mut cache = ClientReleaseCache::default();
        assert_eq!(cache.read(ui.path()).await.as_deref(), Some("build-one"));
        assert_eq!(
            cache.read(ui.path()).await.as_deref(),
            Some("build-one"),
            "an unchanged entry point keeps the cached identity"
        );
        std::fs::write(
            &index,
            r#"<!doctype html><meta name="neha-build" content="build-two-longer">"#,
        )
        .unwrap();
        assert_eq!(
            cache.read(ui.path()).await.as_deref(),
            Some("build-two-longer"),
            "a changed entry point refreshes the cached identity"
        );
        std::fs::remove_file(&index).unwrap();
        assert_eq!(
            cache.read(ui.path()).await,
            None,
            "a missing entry point clears the cache"
        );
    }

    #[tokio::test]
    async fn api_shell_returns_cache_control_no_store() {
        use std::sync::Arc;

        use axum::body::Body;
        use axum::http::header::{CACHE_CONTROL, HOST};
        use axum::http::{Request, StatusCode};
        use tower::ServiceExt as _;

        let home_dir = tempfile::tempdir().unwrap();
        let ui_dir = tempfile::tempdir().unwrap();
        let html =
            r#"<!doctype html><meta name="neha-build" content="build-42"><title>Neha</title>"#;
        std::fs::write(ui_dir.path().join("index.html"), html).unwrap();

        let home = crate::home::Home::open(home_dir.path()).unwrap();
        let mut server = super::SpaceServer::open(home).await.unwrap();
        server.ui = Some(ui_dir.path().to_path_buf());
        let server = Arc::new(server);

        let response = server
            .router()
            .oneshot(
                Request::builder()
                    .uri("/api/shell")
                    .header(HOST, "127.0.0.1")
                    .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                        [127, 0, 0, 1],
                        12345,
                    ))))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("no-store"),
            "/api/shell must never be cached so recovery always reads the live build"
        );
        let body = axum::body::to_bytes(response.into_body(), 1024 * 64)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), html.as_bytes());
    }

    #[tokio::test]
    async fn a_space_origin_redirects_the_console_entry_files_to_its_root() {
        use std::sync::Arc;

        use axum::body::Body;
        use axum::http::header::{HOST, LOCATION};
        use axum::http::{Request, StatusCode};
        use tower::ServiceExt as _;

        let home_dir = tempfile::tempdir().unwrap();
        let ui_dir = tempfile::tempdir().unwrap();
        std::fs::write(
            ui_dir.path().join("index.html"),
            "<!doctype html><title>Space</title>",
        )
        .unwrap();
        for entry in ["console.html", "host.html"] {
            std::fs::write(
                ui_dir.path().join(entry),
                "<!doctype html><html class=\"console-page\"><title>Console</title></html>",
            )
            .unwrap();
        }
        let home = crate::home::Home::open(home_dir.path()).unwrap();
        let mut server = super::SpaceServer::open(home).await.unwrap();
        server.ui = Some(ui_dir.path().to_path_buf());
        let host = server.browser_host.clone();
        let server = Arc::new(server);

        for entry in ["/console.html", "/host.html"] {
            let response = server
                .router()
                .oneshot(
                    Request::builder()
                        .uri(entry)
                        .header(HOST, &host)
                        .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                            [127, 0, 0, 1],
                            12345,
                        ))))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT, "{entry}");
            assert_eq!(
                response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok()),
                Some("/"),
                "{entry} returns to the Space root"
            );
        }
    }

    #[tokio::test]
    async fn client_file_returns_etag_and_304_on_if_none_match() {
        use std::sync::Arc;

        use axum::body::Body;
        use axum::http::header::{CACHE_CONTROL, ETAG, HOST, IF_NONE_MATCH, VARY};
        use axum::http::{Request, StatusCode};
        use tower::ServiceExt as _;

        let home_dir = tempfile::tempdir().unwrap();
        let ui_dir = tempfile::tempdir().unwrap();
        let index_path = ui_dir.path().join("index.html");
        std::fs::write(&index_path, "<!doctype html><title>Neha</title>").unwrap();

        let home = crate::home::Home::open(home_dir.path()).unwrap();
        let mut server = super::SpaceServer::open(home).await.unwrap();
        server.ui = Some(ui_dir.path().to_path_buf());
        let host = server.browser_host.clone();
        let server = Arc::new(server);

        let first = server
            .router()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(HOST, &host)
                    .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                        [127, 0, 0, 1],
                        12345,
                    ))))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        let etag = first
            .headers()
            .get(ETAG)
            .and_then(|value| value.to_str().ok())
            .expect("client_file sets ETag")
            .to_owned();

        let revalidated = server
            .router()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(HOST, &host)
                    .header(IF_NONE_MATCH, &etag)
                    .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                        [127, 0, 0, 1],
                        12345,
                    ))))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(revalidated.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(
            revalidated
                .headers()
                .get(ETAG)
                .and_then(|value| value.to_str().ok()),
            Some(etag.as_str())
        );
        assert_eq!(
            revalidated
                .headers()
                .get(CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("private, no-cache")
        );
        assert_eq!(
            revalidated
                .headers()
                .get(VARY)
                .and_then(|value| value.to_str().ok()),
            Some("Cookie")
        );
        assert!(
            revalidated
                .headers()
                .contains_key("content-security-policy"),
            "304 must retain Space security headers"
        );
        let empty = axum::body::to_bytes(revalidated.into_body(), 1024)
            .await
            .unwrap();
        assert!(empty.is_empty());

        std::fs::write(&index_path, "<!doctype html><title>Updated</title>").unwrap();
        let updated = server
            .router()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(HOST, &host)
                    .header(IF_NONE_MATCH, &etag)
                    .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                        [127, 0, 0, 1],
                        12345,
                    ))))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(updated.status(), StatusCode::OK);
        assert_ne!(
            updated
                .headers()
                .get(ETAG)
                .and_then(|value| value.to_str().ok()),
            Some(etag.as_str())
        );
    }
}
