//! The public client-installer download routes.
//!
//! Two routes share one prefix and one policy:
//!
//! - `GET /downloads/{filename}` serves one immutable, version-stamped asset
//!   from the Operator's directory with `Range` support, so a large installer
//!   resumes instead of restarting.
//! - `GET /downloads/{target}` answers one platform slot's short route with a
//!   `302` to that slot's newest asset, for a QR code that outlives a release.
//!
//! Both are public: a phone that scans a QR code has no Session, and the
//! "install, then sign in" flow the Console offers depends on that. Nothing here
//! reads a request body, so an unauthenticated caller gains only the ability to
//! download the Operator's published installers. The bare prefix answers `404`
//! with or without its trailing slash, so it never falls through to the browser
//! shell.

use axum::body::Body;
use axum::extract::{Path as PathParams, State};
use axum::http::header::{
    ACCEPT_LANGUAGE, ACCEPT_RANGES, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH,
    CONTENT_RANGE, CONTENT_SECURITY_POLICY, CONTENT_TYPE, ETAG, IF_NONE_MATCH, LOCATION, RANGE,
    REFERRER_POLICY, STRICT_TRANSPORT_SECURITY, USER_AGENT, VARY, X_CONTENT_TYPE_OPTIONS,
    X_FRAME_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};
use tokio_util::io::ReaderStream;

use super::error::HostApiError;
use crate::client_downloads::{HostedAsset, HostedTarget};

/// One year, for an asset whose name never changes.
const IMMUTABLE_CACHE: &str = "public, max-age=31536000, immutable";

/// Strict document policy for the static WeChat landing page: inline CSS only,
/// zero scripts, zero external resources, and no framing.
const WECHAT_LANDING_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// The public download routes, merged into the Control Plane router.
pub fn router() -> axum::Router<std::sync::Arc<crate::control_plane::ControlPlane>> {
    // One wildcard route catches every spelling under the prefix, including a
    // doubled slash or an encoded separator. Those must answer `404` rather
    // than falling through to the browser shell, and the handler refuses any
    // target that is not one segment. The bare prefix is routed with and
    // without its trailing slash for the same reason: a catch-all does not
    // match `/downloads/`, which would otherwise serve the browser shell.
    axum::Router::new()
        .route(
            "/downloads/{*target}",
            axum::routing::get(download).head(download_head),
        )
        .route("/downloads", axum::routing::get(not_found).head(not_found))
        .route("/downloads/", axum::routing::get(not_found).head(not_found))
}

/// Answers one download request.
async fn download(
    State(hosting): State<std::sync::Arc<crate::control_plane::ControlPlane>>,
    PathParams(target): PathParams<String>,
    headers: HeaderMap,
) -> Response {
    serve(&hosting, &target, &headers, false).await
}

/// Answers one `HEAD` request: the same headers, no body.
async fn download_head(
    State(hosting): State<std::sync::Arc<crate::control_plane::ControlPlane>>,
    PathParams(target): PathParams<String>,
    headers: HeaderMap,
) -> Response {
    serve(&hosting, &target, &headers, true).await
}

/// Answers a request for the prefix itself.
async fn not_found() -> Response {
    HostApiError::not_found("no such download").into_response()
}

/// Serves one asset, or redirects one short route.
///
/// A request naming an asset is answered from the directory snapshot. A request
/// naming a platform slug is answered with a redirect to that slot's newest
/// asset. Any other name is `404`, including a name that tries to reach outside
/// the directory: the snapshot only ever holds filenames the scan listed, so an
/// unmatched spelling simply misses.
async fn serve(
    hosting: &crate::control_plane::ControlPlane,
    target: &str,
    headers: &HeaderMap,
    head_only: bool,
) -> Response {
    // One segment only: a name that still carries a path separator, an escape,
    // or a control character is not an asset, whatever it spells.
    if target.is_empty()
        || target.contains(['/', '\\', '\0'])
        || target.chars().any(char::is_control)
        || target.starts_with('.')
    {
        return no_such_file();
    }
    let downloads = hosting.client_downloads();
    // Resolve exact filenames and platform slugs against one snapshot,
    // preferring exact filenames so retained versions stay downloadable.
    match downloads.resolve_hosted_target_async(target).await {
        Some(HostedTarget::Asset(asset)) => asset_response(asset, hosting, headers, head_only)
            .await
            .unwrap_or_else(no_such_file),
        Some(HostedTarget::ShortRoute(asset)) => {
            if is_wechat_user_agent(headers) {
                wechat_landing_response(&asset, hosting, headers, head_only)
            } else {
                short_route_redirect(&asset, hosting, headers)
            }
        }
        None => no_such_file(),
    }
}

/// Redirects a short platform route to its newest version-stamped asset.
fn short_route_redirect(
    asset: &HostedAsset,
    hosting: &crate::control_plane::ControlPlane,
    headers: &HeaderMap,
) -> Response {
    let location = format!("/downloads/{}", asset.filename);
    match HeaderValue::from_str(&location) {
        Ok(location) => {
            let mut response = StatusCode::FOUND.into_response();
            let response_headers = response.headers_mut();
            response_headers.insert(LOCATION, location);
            response_headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response_headers.insert(VARY, HeaderValue::from_static("User-Agent"));
            response_headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
            add_hsts_if_https(response_headers, hosting, headers);
            response
        }
        Err(_) => no_such_file(),
    }
}

/// Whether the request came from WeChat's built-in browser, which intercepts
/// direct `.apk` and installer redirects instead of downloading them.
fn is_wechat_user_agent(headers: &HeaderMap) -> bool {
    headers
        .get(USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|ua| ua.to_ascii_lowercase().contains("micromessenger"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LandingLocale {
    En,
    Zh,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WeChatDevice {
    Ios,
    Android,
    Desktop,
}

/// Chooses English or Simplified Chinese from `Accept-Language`.
fn landing_locale(headers: &HeaderMap) -> LandingLocale {
    let mut best: Option<(LandingLocale, f32)> = None;
    for raw in headers
        .get_all(ACCEPT_LANGUAGE)
        .iter()
        .filter_map(|value| value.to_str().ok())
    {
        for range in raw.split(',') {
            let mut parts = range.split(';');
            let tag = parts.next().unwrap_or("").trim().to_ascii_lowercase();
            let locale = if tag == "zh" || tag.starts_with("zh-") {
                LandingLocale::Zh
            } else if tag == "en" || tag.starts_with("en-") {
                LandingLocale::En
            } else {
                continue;
            };
            let mut quality = 1.0_f32;
            for parameter in parts {
                let Some((name, value)) = parameter.split_once('=') else {
                    continue;
                };
                if name.trim().eq_ignore_ascii_case("q") {
                    quality = value.trim().parse::<f32>().unwrap_or(0.0);
                }
            }
            if !(0.0 < quality && quality <= 1.0) {
                continue;
            }
            if best.is_none_or(|(_, current)| quality > current) {
                best = Some((locale, quality));
            }
        }
    }
    best.map_or(LandingLocale::En, |(locale, _)| locale)
}

fn wechat_device(headers: &HeaderMap) -> WeChatDevice {
    let ua = headers
        .get(USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ua.contains("iphone") || ua.contains("ipad") || ua.contains("ipod") {
        WeChatDevice::Ios
    } else if ua.contains("android") {
        WeChatDevice::Android
    } else {
        WeChatDevice::Desktop
    }
}

fn escape_html(raw: &str) -> String {
    let mut escaped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// Serves a lightweight paper-and-ink instruction page when WeChat scans a
/// short download route, so the user opens the same URL in their system
/// browser instead of hitting WeChat's silent `.apk` block.
fn wechat_landing_response(
    asset: &HostedAsset,
    hosting: &crate::control_plane::ControlPlane,
    headers: &HeaderMap,
    head_only: bool,
) -> Response {
    let locale = landing_locale(headers);
    let device = wechat_device(headers);
    let home_href = if hosting.single_origin() {
        "/"
    } else {
        "/console"
    };
    let html = render_wechat_landing_html(&asset.filename, locale, device, home_href);
    let length = html.len();
    let body = if head_only {
        Body::empty()
    } else {
        Body::from(html)
    };
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::OK;
    let response_headers = response.headers_mut();
    response_headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    response_headers.insert(CONTENT_LENGTH, HeaderValue::from(length));
    response_headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response_headers.insert(
        VARY,
        HeaderValue::from_static("User-Agent, Accept-Language"),
    );
    response_headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response_headers.insert(X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    response_headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response_headers.insert(
        "x-robots-tag",
        HeaderValue::from_static("noindex, nofollow, noarchive"),
    );
    response_headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(WECHAT_LANDING_CSP),
    );
    add_hsts_if_https(response_headers, hosting, headers);
    response
}

fn render_wechat_landing_html(
    filename: &str,
    locale: LandingLocale,
    device: WeChatDevice,
    home_href: &str,
) -> String {
    let lang = match locale {
        LandingLocale::Zh => "zh-CN",
        LandingLocale::En => "en",
    };
    let escaped_filename = escape_html(filename);
    let (title, body, steps_html, footer_html, show_pointer) = match (locale, device) {
        (LandingLocale::Zh, WeChatDevice::Android) => (
            "在浏览器中打开以下载 Neha",
            "微信内置浏览器不支持直接下载安装包。",
            "<ol><li>点击右上角「···」按钮</li><li>选择「在浏览器中打开」，打开此页后将自动开始下载</li></ol>",
            format!("<p class=\"meta\">{escaped_filename}</p>"),
            true,
        ),
        (LandingLocale::En, WeChatDevice::Android) => (
            "Open in your browser to download Neha",
            "WeChat cannot download installers directly inside its built-in browser.",
            "<ol><li>Tap ··· in the top-right corner</li><li>Choose Open in Browser; the download starts automatically</li></ol>",
            format!("<p class=\"meta\">{escaped_filename}</p>"),
            true,
        ),
        (LandingLocale::Zh, WeChatDevice::Ios) => (
            "在 Safari 中打开 Neha",
            "iPhone 和 iPad 无需下载安装包，添加到主屏幕后即可全屏使用并接收通知。",
            "<ol><li>先点击下方「前往 Neha 主页」离开当前下载页</li><li>进入主页后点击右上角「···」选择「在 Safari 中打开」，再通过底部「分享」添加到主屏幕</li></ol>",
            format!("<a class=\"btn\" href=\"{home_href}\">前往 Neha 主页</a>"),
            false,
        ),
        (LandingLocale::En, WeChatDevice::Ios) => (
            "Open Neha in Safari",
            "No installer is needed on iPhone or iPad. Add Neha to your Home Screen in Safari for full-screen use and notifications.",
            "<ol><li>Tap Open Neha below to leave this download link first</li><li>On the home page, tap ··· and choose Open in Safari, then Share and Add to Home Screen</li></ol>",
            format!("<a class=\"btn\" href=\"{home_href}\">Open Neha</a>"),
            false,
        ),
        (LandingLocale::Zh, WeChatDevice::Desktop) => (
            "在默认浏览器中打开以下载 Neha",
            "微信内置浏览器可能无法直接下载安装包。请点击右上角菜单选择「在默认浏览器中打开」，打开后将自动开始下载。",
            "",
            format!("<p class=\"meta\">{escaped_filename}</p>"),
            false,
        ),
        (LandingLocale::En, WeChatDevice::Desktop) => (
            "Open in your default browser to download Neha",
            "WeChat may block installer downloads in its built-in browser. Choose Open in Default Browser from the top-right menu to start the download.",
            "",
            format!("<p class=\"meta\">{escaped_filename}</p>"),
            false,
        ),
    };
    let pointer_html = if show_pointer {
        "<div class=\"pointer\" aria-hidden=\"true\"><svg width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.75\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M7 17L17 7\"/><path d=\"M9 7h8v8\"/></svg></div>"
    } else {
        ""
    };
    format!(
        "<!doctype html>\
<html lang=\"{lang}\">\
<head>\
<meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<meta name=\"robots\" content=\"noindex,nofollow\">\
<title>{title}</title>\
<style>\
:root{{color-scheme:light dark;--ground:#ffffff;--ink:#0a0a0a;--ink-2:#3c3c3c;--ink-3:#525252;--line:#e8e8e8;}}\
@media(prefers-color-scheme:dark){{:root{{--ground:#0a0a0a;--ink:#f5f5f5;--ink-2:#c8c8c8;--ink-3:#a3a3a3;--line:#2a2a2a;}}}}\
*{{box-sizing:border-box;}}\
body{{margin:0;min-height:100dvh;padding:20px 20px 40px;background:var(--ground);color:var(--ink);font-family:-apple-system,BlinkMacSystemFont,\"Segoe UI\",\"PingFang SC\",\"Hiragino Sans GB\",sans-serif;line-height:1.6;-webkit-font-smoothing:antialiased;}}\
.pointer{{display:flex;justify-content:flex-end;margin-bottom:12px;color:var(--ink-2);}}\
main{{max-width:440px;margin:0 auto;padding:24px;border:1px solid var(--line);border-radius:12px;}}\
.brand{{margin:0 0 12px;font-size:13px;font-weight:600;letter-spacing:0.04em;color:var(--ink-3);}}\
h1{{margin:0 0 10px;font-size:20px;font-weight:600;line-height:1.35;}}\
p{{margin:0 0 16px;font-size:15px;color:var(--ink-2);}}\
ol{{margin:0 0 20px;padding-left:20px;font-size:15px;color:var(--ink);}}\
li+li{{margin-top:8px;}}\
.meta{{margin:0;padding-top:14px;border-top:1px solid var(--line);font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:13px;color:var(--ink-3);word-break:break-all;}}\
.btn{{display:inline-block;padding:10px 16px;border:1px solid var(--ink);border-radius:8px;background:var(--ink);color:var(--ground);font-size:14px;font-weight:500;text-decoration:none;}}\
</style>\
</head>\
<body>\
{pointer_html}\
<main>\
<p class=\"brand\">Neha</p>\
<h1>{title}</h1>\
<p>{body}</p>\
{steps_html}\
{footer_html}\
</main>\
</body>\
</html>"
    )
}

/// The `404` every unmatched name answers, so a probe learns nothing about the
/// directory's contents.
fn no_such_file() -> Response {
    HostApiError::not_found("no such download").into_response()
}

/// Opens one asset without following a link at its final component, on the
/// blocking pool: a slow or cold disk never stalls an async worker.
///
/// The directory scan already refuses a symlink, but a file replaced after the
/// snapshot was taken would otherwise be followed. Each platform refuses that
/// swap in its own open call: `O_NOFOLLOW` on Unix, and
/// `FILE_FLAG_OPEN_REPARSE_POINT` on Windows, whose default open follows a
/// reparse point. A platform with neither refuses the asset rather than risk
/// serving a file from outside the directory.
async fn open_asset(path: &std::path::Path) -> Option<(tokio::fs::File, std::fs::Metadata)> {
    let path = path.to_path_buf();
    let (file, metadata) = tokio::task::spawn_blocking(move || open_asset_nofollow_blocking(&path))
        .await
        .ok()??;
    Some((tokio::fs::File::from_std(file), metadata))
}

#[cfg(unix)]
fn open_asset_nofollow_blocking(
    path: &std::path::Path,
) -> Option<(std::fs::File, std::fs::Metadata)> {
    use std::os::unix::fs::OpenOptionsExt as _;

    let mut options = std::fs::OpenOptions::new();
    options.read(true).custom_flags(libc::O_NOFOLLOW);
    let file = options.open(path).ok()?;
    // The handle names the file this call opened, so a name swapped afterwards
    // cannot redirect the bytes.
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    Some((file, metadata))
}

#[cfg(windows)]
fn open_asset_nofollow_blocking(
    path: &std::path::Path,
) -> Option<(std::fs::File, std::fs::Metadata)> {
    use std::os::windows::fs::OpenOptionsExt as _;

    // `FILE_FLAG_OPEN_REPARSE_POINT` opens the reparse point itself, so a
    // symlink or junction is refused instead of followed.
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let mut options = std::fs::OpenOptions::new();
    options
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    let file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || is_reparse_point(&metadata) {
        return None;
    }
    Some((file, metadata))
}

#[cfg(windows)]
fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;

    // `FILE_ATTRIBUTE_REPARSE_POINT` marks a symlink, junction, or any other
    // reparse point; none of them is an installer this deployment published.
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(any(unix, windows)))]
fn open_asset_nofollow_blocking(
    _path: &std::path::Path,
) -> Option<(std::fs::File, std::fs::Metadata)> {
    // No way to refuse a swap on this platform, so the asset is not served.
    None
}

/// Builds one asset response with `Range`, `ETag`, and the download headers.
///
/// Returns `None` when the file is no longer where the snapshot found it, so a
/// deleted or replaced asset answers `404` instead of a broken body.
async fn asset_response(
    asset: HostedAsset,
    hosting: &crate::control_plane::ControlPlane,
    request_headers: &HeaderMap,
    head_only: bool,
) -> Option<Response> {
    let etag = HeaderValue::from_str(&asset.etag).ok()?;
    if if_none_match(request_headers, &etag) {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        add_download_headers(response.headers_mut(), &asset, hosting, request_headers)?;
        response.headers_mut().insert(ETAG, etag);
        response.headers_mut().remove(CONTENT_LENGTH);
        return Some(response);
    }
    // `open_asset` validates `metadata.is_file()` on the opened descriptor, so
    // a name swapped between the scan and this open cannot redirect the bytes.
    let (mut file, metadata) = open_asset(&asset.path).await?;
    let total = metadata.len();
    let range = resolve_range(request_headers, total);
    if range == ResolvedRange::Unsatisfiable {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
        add_download_headers(response.headers_mut(), &asset, hosting, request_headers)?;
        response.headers_mut().insert(ETAG, etag);
        response.headers_mut().insert(
            CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes */{total}")).ok()?,
        );
        response
            .headers_mut()
            .insert(CONTENT_LENGTH, HeaderValue::from(0));
        return Some(response);
    }
    let (status, length, content_range) = match range {
        ResolvedRange::Full => (StatusCode::OK, total, None),
        ResolvedRange::Partial { start, end } => (
            StatusCode::PARTIAL_CONTENT,
            end - start + 1,
            Some(HeaderValue::from_str(&format!("bytes {start}-{end}/{total}")).ok()?),
        ),
        ResolvedRange::Unsatisfiable => unreachable!("handled above"),
    };
    if let ResolvedRange::Partial { start, .. } = range {
        file.seek(std::io::SeekFrom::Start(start)).await.ok()?;
    }
    let body = if head_only {
        Body::empty()
    } else {
        Body::from_stream(ReaderStream::new(file.take(length)))
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    add_download_headers(response.headers_mut(), &asset, hosting, request_headers)?;
    let response_headers = response.headers_mut();
    response_headers.insert(ETAG, etag);
    response_headers.insert(CONTENT_LENGTH, HeaderValue::from(length));
    if let Some(content_range) = content_range {
        response_headers.insert(CONTENT_RANGE, content_range);
    }
    Some(response)
}

/// Adds the media type, disposition, cache, and transport-security headers.
fn add_download_headers(
    headers: &mut HeaderMap,
    asset: &HostedAsset,
    hosting: &crate::control_plane::ControlPlane,
    request_headers: &HeaderMap,
) -> Option<()> {
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static(asset.platform.content_type()),
    );
    headers.insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"{}\"", asset.filename)).ok()?,
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(IMMUTABLE_CACHE));
    headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    add_hsts_if_https(headers, hosting, request_headers);
    Some(())
}

/// Pins the request's host to HTTPS when the request reached this deployment
/// over it, the same decision for an asset and for a short-route redirect.
fn add_hsts_if_https(
    headers: &mut HeaderMap,
    hosting: &crate::control_plane::ControlPlane,
    request_headers: &HeaderMap,
) {
    if over_https(
        hosting.external_origin(),
        &hosting.config.origin,
        &hosting.config.domain,
        request_headers,
    ) {
        headers.insert(
            STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        );
    }
}

/// Whether a request reached the deployment over HTTPS, which is when
/// `Strict-Transport-Security` is set: the request names the external HTTPS
/// origin, or the deployment's own origin is HTTPS. This mirrors the browser
/// shell's static-file policy, so a plain-HTTP loopback development listener
/// never pins a browser to HTTPS for its host.
///
/// A request without a `Host` header, as HTTP/2 behind some proxies carries
/// none, names the deployment's own domain.
fn over_https(
    external_origin: Option<&str>,
    config_origin: &str,
    config_domain: &str,
    request_headers: &HeaderMap,
) -> bool {
    let host = request_headers
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or(config_domain);
    external_origin.is_some_and(|origin| neha_net::authority::same_authority(origin, host, "https"))
        || config_origin.starts_with("https://")
}

/// A single byte range the server can answer for one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResolvedRange {
    /// Serve the whole file with `200 OK`.
    Full,
    /// Serve one inclusive byte span with `206 Partial Content`.
    Partial {
        /// The first byte offset.
        start: u64,
        /// The last byte offset, inclusive.
        end: u64,
    },
    /// The request named bytes outside the file: answer `416`.
    Unsatisfiable,
}

/// Resolves one request's `Range` header against a file's length.
///
/// Only a single `bytes` range is supported, matching the Space's File
/// responses: a multi-range request, another unit, and malformed syntax are
/// ignored as RFC 9110 permits, so the caller serves the whole file.
fn resolve_range(headers: &HeaderMap, total: u64) -> ResolvedRange {
    let Some(value) = headers.get(RANGE).and_then(|value| value.to_str().ok()) else {
        return ResolvedRange::Full;
    };
    let Some((unit, spec)) = value.trim().split_once('=') else {
        return ResolvedRange::Full;
    };
    if !unit.trim().eq_ignore_ascii_case("bytes") {
        return ResolvedRange::Full;
    }
    let spec = spec.trim();
    if spec.is_empty() || spec.contains(',') {
        return ResolvedRange::Full;
    }
    let Some((first, last)) = spec.split_once('-') else {
        return ResolvedRange::Full;
    };
    let first = first.trim();
    let last = last.trim();
    if total == 0 {
        return ResolvedRange::Unsatisfiable;
    }
    if first.is_empty() {
        let Some(suffix) = byte_position(last) else {
            return ResolvedRange::Full;
        };
        if suffix == 0 {
            return ResolvedRange::Unsatisfiable;
        }
        let start = total.saturating_sub(suffix);
        return ResolvedRange::Partial {
            start,
            end: total - 1,
        };
    }
    let Some(start) = byte_position(first) else {
        return ResolvedRange::Full;
    };
    if start >= total {
        return ResolvedRange::Unsatisfiable;
    }
    let end = if last.is_empty() {
        total - 1
    } else {
        let Some(end) = byte_position(last) else {
            return ResolvedRange::Full;
        };
        if end < start {
            return ResolvedRange::Full;
        }
        end.min(total - 1)
    };
    ResolvedRange::Partial { start, end }
}

/// Parses one byte position, accepting only ASCII digits.
fn byte_position(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Matches `If-None-Match` with RFC 9110's weak comparison for GET and HEAD.
fn if_none_match(headers: &HeaderMap, etag: &HeaderValue) -> bool {
    let Ok(expected) = etag.to_str() else {
        return false;
    };
    headers.get_all(IF_NONE_MATCH).iter().any(|value| {
        let Ok(value) = value.to_str() else {
            return false;
        };
        value
            .split(',')
            .map(str::trim)
            .any(|candidate| candidate == "*" || candidate.trim_start_matches("W/") == expected)
    })
}

#[cfg(test)]
mod tests {
    use super::{ResolvedRange, open_asset, over_https, resolve_range};
    use axum::http::header::{HOST, RANGE};
    use axum::http::{HeaderMap, HeaderValue};

    fn range_headers(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(RANGE, HeaderValue::from_str(value).expect("a range header"));
        headers
    }

    fn host_headers(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(HOST, HeaderValue::from_str(value).expect("a host header"));
        headers
    }

    #[test]
    fn hsts_follows_the_request_host_and_falls_back_to_the_deployment_domain() {
        let https = "https://neha.test";
        let loopback = "http://127.0.0.1:4040";
        let external = Some("https://neha.example");
        // An HTTPS deployment origin pins every host its routes answer.
        assert!(over_https(
            None,
            https,
            "neha.test",
            &host_headers("neha.test")
        ));
        assert!(over_https(
            None,
            https,
            "neha.test",
            &host_headers("other.test")
        ));
        assert!(
            over_https(None, https, "neha.test", &HeaderMap::new()),
            "a request without a Host header names the deployment's own domain"
        );
        // A plain-HTTP deployment is pinned only by its external HTTPS origin.
        assert!(over_https(
            external,
            loopback,
            "localhost",
            &host_headers("neha.example")
        ));
        assert!(
            over_https(external, loopback, "neha.example", &HeaderMap::new()),
            "without a Host header, config_domain must match external_origin on a plain-HTTP listener"
        );
        assert!(!over_https(
            external,
            loopback,
            "localhost",
            &host_headers("localhost")
        ));
        assert!(
            !over_https(external, loopback, "localhost", &HeaderMap::new()),
            "without a Host header, a non-matching config_domain must not pin HSTS"
        );
        assert!(!over_https(
            None,
            loopback,
            "localhost",
            &host_headers("localhost")
        ));
        // An external origin on plain HTTP pins nothing.
        assert!(!over_https(
            Some("http://neha.example"),
            loopback,
            "localhost",
            &host_headers("neha.example")
        ));
    }

    #[test]
    fn one_bytes_range_resolves_to_an_inclusive_span() {
        assert_eq!(
            resolve_range(&range_headers("bytes=0-499"), 1000),
            ResolvedRange::Partial { start: 0, end: 499 }
        );
        assert_eq!(
            resolve_range(&range_headers("bytes=500-"), 1000),
            ResolvedRange::Partial {
                start: 500,
                end: 999
            }
        );
        assert_eq!(
            resolve_range(&range_headers("bytes=-100"), 1000),
            ResolvedRange::Partial {
                start: 900,
                end: 999
            }
        );
        assert_eq!(
            resolve_range(&range_headers("bytes=0-9999"), 1000),
            ResolvedRange::Partial { start: 0, end: 999 },
            "a range past the end is clamped, not refused"
        );
        assert_eq!(resolve_range(&HeaderMap::new(), 1000), ResolvedRange::Full);
    }

    #[test]
    fn an_unreachable_range_is_unsatisfiable_and_junk_serves_the_whole_file() {
        assert_eq!(
            resolve_range(&range_headers("bytes=1000-"), 1000),
            ResolvedRange::Unsatisfiable
        );
        assert_eq!(
            resolve_range(&range_headers("bytes=-0"), 1000),
            ResolvedRange::Unsatisfiable
        );
        assert_eq!(
            resolve_range(&range_headers("bytes=-1"), 0),
            ResolvedRange::Unsatisfiable,
            "an empty file has no representable span"
        );
        for value in [
            "bytes=0-9,20-29",
            "items=0-9",
            "bytes=abc-def",
            "bytes=10-5",
            "0-9",
            "bytes=",
        ] {
            assert_eq!(
                resolve_range(&range_headers(value), 1000),
                ResolvedRange::Full,
                "{value:?} serves the whole file"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn open_asset_refuses_a_symlink_and_opens_a_regular_file() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let outside = tempfile::tempdir().expect("an outside directory");
        let secret = outside.path().join("secret");
        std::fs::write(&secret, b"outside").expect("the outside file");

        // A name that is a symlink never opens, whatever it points at.
        let link = directory.path().join("link");
        std::os::unix::fs::symlink(&secret, &link).expect("a symlink");
        assert!(
            open_asset(&link).await.is_none(),
            "a symlink must never be followed, even after the scan"
        );
        let dangling = directory.path().join("dangling");
        std::os::unix::fs::symlink(outside.path().join("missing"), &dangling)
            .expect("a dangling symlink");
        assert!(open_asset(&dangling).await.is_none());

        // A regular file still opens: the refusal is about the link, not the
        // open itself.
        let regular = directory.path().join("regular");
        std::fs::write(&regular, b"installer").expect("a regular file");
        let (mut file, metadata) = open_asset(&regular).await.expect("a regular file opens");
        assert_eq!(metadata.len(), 9);
        let mut body = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut file, &mut body)
            .await
            .expect("the body");
        assert_eq!(body, "installer");

        // A directory is not an asset either.
        assert!(open_asset(directory.path()).await.is_none());
    }

    #[test]
    fn a_first_byte_at_or_past_the_end_is_unsatisfiable() {
        assert_eq!(
            resolve_range(&range_headers("bytes=999-1000"), 1000),
            ResolvedRange::Partial {
                start: 999,
                end: 999
            }
        );
        assert_eq!(
            resolve_range(&range_headers("bytes=1000-1000"), 1000),
            ResolvedRange::Unsatisfiable
        );
    }
}
