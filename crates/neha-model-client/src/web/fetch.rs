//! The bounded, SSRF-resistant built-in `web_fetch` implementation.

use std::time::Duration;

use futures_util::StreamExt;
use neha::model::WebActivityRecord;
use neha::model::WebSource;
use neha_net::net::{SecurityPolicy, WebFetchResolver};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, LOCATION};

use super::WebError;
use super::WebFetchPage;
use crate::ModelClient;

/// The maximum encoded response body one Fetch reads.
pub const MAX_FETCH_BYTES: usize = 5 * 1024 * 1024;
/// The maximum number of redirect hops followed after the first response.
pub const MAX_FETCH_REDIRECTS: usize = 5;
/// The total time budget for all redirects and the body read.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
/// The default page slice size in Unicode characters.
pub const DEFAULT_FETCH_MAX_CHARS: usize = 12_000;
/// The largest page slice a caller may request.
pub const MAX_FETCH_MAX_CHARS: usize = 40_000;
/// The maximum number of DOM tags the Markdown parser will model.
pub const MAX_HTML_NODES: usize = 10_000;
/// The maximum tokenizer steps before the linear fallback takes over.
pub const MAX_HTML_SCAN_STEPS: usize = 200_000;

/// Caller controls for one built-in page read.
#[derive(Clone, Debug)]
pub struct WebFetchOptions {
    /// Zero-based Unicode-character offset into the complete Markdown page.
    pub offset: usize,
    /// Characters to return; `0` selects [`DEFAULT_FETCH_MAX_CHARS`].
    pub max_chars: usize,
    /// Custom request headers. They are removed on every cross-origin redirect.
    pub headers: Vec<(String, String)>,
    /// Hosts grounded by the current Run's user text or successful searches.
    pub grounded_hosts: Vec<String>,
    /// Whether the Run already carries external taint.
    pub external_taint: bool,
}

impl Default for WebFetchOptions {
    fn default() -> Self {
        Self {
            offset: 0,
            max_chars: DEFAULT_FETCH_MAX_CHARS,
            headers: Vec::new(),
            grounded_hosts: Vec::new(),
            external_taint: false,
        }
    }
}

/// Fetches one HTTP(S) page under the dedicated [`neha_net::net`] policy.
///
/// Redirects are followed manually, at most five times, and every hop is
/// revalidated. A tainted Run cannot cross to a host outside
/// [`WebFetchOptions::grounded_hosts`]; the error names the target so the Model
/// can ask for a fresh approval. HTML conversion runs on a blocking worker and
/// both the body and the total operation are strictly bounded.
pub async fn fetch(
    client: &ModelClient,
    url: &str,
    options: WebFetchOptions,
) -> Result<WebFetchPage, WebError> {
    tokio::time::timeout(FETCH_TIMEOUT, fetch_inner(client, url, options))
        .await
        .map_err(|_| WebError::Timeout)?
}

async fn fetch_inner(
    client: &ModelClient,
    url: &str,
    options: WebFetchOptions,
) -> Result<WebFetchPage, WebError> {
    let mut current = validate_fetch_url(url, true)?;
    let mut headers = initial_headers(&options)?;
    let resolver = client.web_fetch_resolver();
    let http = client.web_client()?;
    let mut redirects = 0_usize;
    loop {
        ensure_host_allowed(&resolver, &current).await?;
        let response = http
            .get(current.clone())
            .headers(headers.clone())
            .send()
            .await
            .map_err(transport_error)?;
        if response.status().is_redirection() {
            if redirects == MAX_FETCH_REDIRECTS {
                return Err(WebError::TooManyRedirects);
            }
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or(WebError::Protocol)?;
            let next = current.join(location).map_err(|_| {
                WebError::InvalidUrl("the redirect target is not a valid URL".to_owned())
            })?;
            validate_fetch_url(next.as_str(), true)?;
            if origin(&current) != origin(&next) {
                ensure_redirect_allowed(&next, &options)?;
                // Custom headers can carry tenant credentials or private
                // context. They never cross to a new origin.
                headers = HeaderMap::new();
            }
            current = next;
            redirects += 1;
            continue;
        }
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let bytes = read_body_limit(response).await?;
            let detail = String::from_utf8_lossy(&bytes);
            return Err(WebError::Http {
                status,
                detail: crate::truncate_detail(&detail),
                retry_after: None,
            });
        }
        return page_from_response(response, current, options).await;
    }
}

/// Validates the URL form used by built-in Fetch.
pub(super) fn validate_fetch_url(url: &str, check_host: bool) -> Result<reqwest::Url, WebError> {
    if url.len() > 8_192 || url.chars().any(char::is_control) {
        return Err(WebError::InvalidUrl(
            "the URL must be at most 8192 bytes and contain no control characters".to_owned(),
        ));
    }
    let parsed = reqwest::Url::parse(url)
        .map_err(|_| WebError::InvalidUrl("the URL is not valid".to_owned()))?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(WebError::InvalidUrl(
            "only http/https URLs without embedded credentials are allowed".to_owned(),
        ));
    }
    if check_host {
        let host = parsed.host_str().unwrap_or_default();
        if !neha_net::net::web_fetch_host_allowed(&SecurityPolicy::default(), host) {
            return Err(WebError::Policy);
        }
    }
    Ok(parsed)
}

async fn ensure_host_allowed(
    resolver: &WebFetchResolver,
    url: &reqwest::Url,
) -> Result<(), WebError> {
    let host = url
        .host_str()
        .ok_or_else(|| WebError::InvalidUrl("the URL has no host".to_owned()))?;
    resolver
        .resolve_allowed(host)
        .await
        .map(|_| ())
        .map_err(|_| WebError::Policy)
}

fn ensure_redirect_allowed(next: &reqwest::Url, options: &WebFetchOptions) -> Result<(), WebError> {
    if options.external_taint {
        let host = normalize_host(next.host_str().unwrap_or_default());
        if !options
            .grounded_hosts
            .iter()
            .any(|grounded| normalize_host(grounded) == host)
        {
            return Err(WebError::RedirectApprovalRequired {
                url: next.to_string(),
            });
        }
    }
    Ok(())
}

fn origin(url: &reqwest::Url) -> (String, String, u16) {
    (
        url.scheme().to_owned(),
        url.host_str().unwrap_or_default().to_ascii_lowercase(),
        url.port_or_known_default().unwrap_or(0),
    )
}

fn normalize_host(host: &str) -> String {
    host.trim()
        .trim_end_matches('.')
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn initial_headers(options: &WebFetchOptions) -> Result<HeaderMap, WebError> {
    let mut headers = HeaderMap::new();
    for (name, value) in &options.headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| WebError::InvalidUrl("invalid web_fetch header name".to_owned()))?;
        if matches!(
            name.as_str(),
            "host"
                | "authorization"
                | "cookie"
                | "proxy-authorization"
                | "content-length"
                | "transfer-encoding"
                | "connection"
        ) {
            return Err(WebError::InvalidUrl(format!(
                "the web_fetch header {name} is not allowed"
            )));
        }
        headers.insert(
            name,
            HeaderValue::from_str(value)
                .map_err(|_| WebError::InvalidUrl("invalid web_fetch header value".to_owned()))?,
        );
    }
    Ok(headers)
}

async fn page_from_response(
    response: reqwest::Response,
    final_url: reqwest::Url,
    options: WebFetchOptions,
) -> Result<WebFetchPage, WebError> {
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let bytes = read_body_limit(response).await?;
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if is_binary_mime(&mime) || has_binary_magic(&bytes) {
        return Err(WebError::UnsupportedContent);
    }
    let html = mime == "text/html" || mime == "application/xhtml+xml" || looks_like_html(&bytes);
    let (title, markdown) = if html {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let base = final_url.to_string();
        let extracted = tokio::task::spawn_blocking(move || extract_html(&text, &base))
            .await
            .map_err(|_| WebError::Protocol)?;
        (extracted.title, extracted.markdown)
    } else {
        (String::new(), String::from_utf8_lossy(&bytes).into_owned())
    };
    if markdown.trim().is_empty() {
        return Err(WebError::Empty);
    }
    let (content, offset, total_chars, next_offset) =
        paginate_markdown(&markdown, options.offset, options.max_chars);
    let activity = WebActivityRecord::fetch(
        final_url.to_string(),
        vec![WebSource::new(
            if title.is_empty() {
                final_url.as_str()
            } else {
                &title
            },
            final_url.as_str(),
            None,
        )],
    );
    Ok(WebFetchPage {
        final_url: final_url.to_string(),
        title,
        content,
        offset,
        total_chars,
        next_offset,
        activity,
        billable_requests: 0,
    })
}

/// Reads a response body while enforcing the shared 5 MiB limit.
pub(super) async fn read_body_limit(response: reqwest::Response) -> Result<Vec<u8>, WebError> {
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(transport_error)?;
        if body.len().saturating_add(chunk.len()) > MAX_FETCH_BYTES {
            return Err(WebError::BodyTooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn transport_error(error: reqwest::Error) -> WebError {
    if error.is_timeout() {
        WebError::Timeout
    } else if neha_net::net::find_policy_error(&error).is_some() {
        WebError::Policy
    } else {
        let detail = error.url().map_or_else(
            || error.to_string(),
            |url| error.to_string().replace(url.as_str(), "<url>"),
        );
        WebError::Transport(crate::truncate_detail(&detail))
    }
}

fn is_binary_mime(mime: &str) -> bool {
    mime == "application/pdf"
        || mime == "application/octet-stream"
        || mime.starts_with("image/")
        || mime.starts_with("audio/")
        || mime.starts_with("video/")
        || mime.starts_with("font/")
        || matches!(
            mime,
            "application/zip"
                | "application/gzip"
                | "application/x-gzip"
                | "application/x-tar"
                | "application/x-7z-compressed"
                | "application/x-rar-compressed"
                | "application/msword"
                | "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
                | "application/vnd.ms-excel"
                | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        )
}

fn has_binary_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(b"%PDF-")
        || bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(b"\xff\xd8\xff")
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || bytes.starts_with(b"PK\x03\x04")
        || bytes.starts_with(b"\x1f\x8b")
        || bytes.starts_with(b"\x7fELF")
        || bytes.starts_with(b"RIFF")
        || bytes.starts_with(b"\x00\x00\x01\x00")
        || bytes
            .get(..bytes.len().min(512))
            .is_some_and(|prefix| prefix.contains(&0))
}

fn looks_like_html(bytes: &[u8]) -> bool {
    let prefix = String::from_utf8_lossy(bytes.get(..bytes.len().min(512)).unwrap_or(bytes))
        .to_ascii_lowercase();
    prefix.contains("<html") || prefix.contains("<!doctype html") || prefix.contains("<body")
}

fn paginate_markdown(
    markdown: &str,
    requested_offset: usize,
    requested_max: usize,
) -> (String, usize, usize, Option<usize>) {
    let total_chars = markdown.chars().count();
    let offset = requested_offset.min(total_chars);
    let max = if requested_max == 0 {
        DEFAULT_FETCH_MAX_CHARS
    } else {
        requested_max.min(MAX_FETCH_MAX_CHARS)
    };
    let end = offset.saturating_add(max).min(total_chars);
    let content = markdown.chars().skip(offset).take(end - offset).collect();
    let next_offset = (end < total_chars).then_some(end);
    (content, offset, total_chars, next_offset)
}

#[derive(Debug, Default)]
struct HtmlExtraction {
    title: String,
    markdown: String,
}

struct OpenTag {
    name: String,
    suffix: String,
}

fn extract_html(html: &str, base_url: &str) -> HtmlExtraction {
    let bytes = html.as_bytes();
    let mut output = String::with_capacity(html.len().min(MAX_FETCH_BYTES));
    let mut opened: Vec<OpenTag> = Vec::new();
    let mut title = String::new();
    let mut capture_title = false;
    let mut pre_depth = 0_usize;
    let mut pending_space = false;
    let mut skip_until = None::<String>;
    let mut index = 0_usize;
    let mut steps = 0_usize;
    let mut nodes = 0_usize;
    while index < bytes.len() {
        steps += 1;
        if steps > MAX_HTML_SCAN_STEPS || nodes > MAX_HTML_NODES {
            return linear_html_fallback(html);
        }
        if let Some(name) = &skip_until {
            let closing = format!("</{name}");
            let Some(found) = find_ascii_case_insensitive(html, index, &closing) else {
                break;
            };
            let Some(end) = find_tag_end(html, found) else {
                break;
            };
            index = end + 1;
            skip_until = None;
            continue;
        }
        if bytes[index] != b'<' {
            let next = html[index..].find('<').map_or(html.len(), |at| index + at);
            let text = decode_entities(&html[index..next]);
            push_text(
                &mut output,
                &mut title,
                capture_title,
                pre_depth > 0,
                &mut pending_space,
                &text,
            );
            index = next;
            continue;
        }
        if html[index..].starts_with("<!--") {
            let Some(end) = html[index + 4..].find("-->") else {
                break;
            };
            index = index + 4 + end + 3;
            continue;
        }
        let Some(end) = find_tag_end(html, index) else {
            return linear_html_fallback(html);
        };
        let raw = &html[index + 1..end];
        if raw.starts_with('!') || raw.starts_with('?') {
            index = end + 1;
            continue;
        }
        let closing = raw.starts_with('/');
        let raw = raw.strip_prefix('/').unwrap_or(raw).trim_start();
        let name_len = raw
            .char_indices()
            .take_while(|(_, character)| {
                character.is_ascii_alphanumeric() || *character == '-' || *character == ':'
            })
            .last()
            .map_or(0, |(index, character)| index + character.len_utf8());
        if name_len == 0 {
            push_text(
                &mut output,
                &mut title,
                capture_title,
                pre_depth > 0,
                &mut pending_space,
                "<",
            );
            index += 1;
            continue;
        }
        let name = raw[..name_len].to_ascii_lowercase();
        let attributes = &raw[name_len..];
        nodes += 1;
        index = end + 1;
        if closing {
            if name == "title" {
                capture_title = false;
            }
            if name == "pre" {
                pre_depth = pre_depth.saturating_sub(1);
            }
            if let Some(position) = opened.iter().rposition(|tag| tag.name == name) {
                while opened.len() > position {
                    let tag = opened.pop().expect("an open tag");
                    output.push_str(&tag.suffix);
                }
            }
            continue;
        }
        if is_skipped_element(&name) {
            skip_until = Some(name);
            continue;
        }
        if name == "title" {
            capture_title = true;
            title.clear();
            opened.push(OpenTag {
                name,
                suffix: String::new(),
            });
            continue;
        }
        if is_void_element(&name) {
            match name.as_str() {
                "br" => {
                    output.push('\n');
                    pending_space = false;
                }
                "hr" => {
                    block_break(&mut output);
                    output.push_str("---");
                    block_break(&mut output);
                }
                "img" => {
                    let alt = attribute(attributes, "alt").unwrap_or_default();
                    if let Some(src) = attribute(attributes, "src")
                        && let Some(url) = safe_link(base_url, &decode_entities(src))
                    {
                        output.push_str("![");
                        output.push_str(&decode_entities(alt));
                        output.push_str("](");
                        output.push_str(&url);
                        output.push(')');
                    }
                }
                _ => {}
            }
            continue;
        }
        let mut suffix = String::new();
        match name.as_str() {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = name.as_bytes()[1] - b'0';
                block_break(&mut output);
                for _ in 0..level {
                    output.push('#');
                }
                output.push(' ');
                suffix = "\n\n".to_owned();
            }
            "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "aside"
            | "nav" | "figure" | "figcaption" | "dl" | "dt" | "dd" => {
                block_break(&mut output);
                suffix = "\n\n".to_owned();
            }
            "li" => {
                block_break(&mut output);
                output.push_str("- ");
                suffix = "\n".to_owned();
            }
            "ul" | "ol" | "table" | "thead" | "tbody" | "tr" => {
                block_break(&mut output);
                suffix = "\n".to_owned();
            }
            "blockquote" => {
                block_break(&mut output);
                output.push_str("> ");
                suffix = "\n\n".to_owned();
            }
            "strong" | "b" => {
                output.push_str("**");
                suffix = "**".to_owned();
            }
            "em" | "i" => {
                output.push('*');
                suffix = "*".to_owned();
            }
            "del" | "s" => {
                output.push_str("~~");
                suffix = "~~".to_owned();
            }
            "code" if pre_depth == 0 => {
                output.push('`');
                suffix = "`".to_owned();
            }
            "pre" => {
                block_break(&mut output);
                output.push_str("```\n");
                suffix = "\n```\n\n".to_owned();
                pre_depth += 1;
            }
            "a" => {
                if let Some(href) = attribute(attributes, "href")
                    && let Some(url) = safe_link(base_url, &decode_entities(href))
                {
                    output.push('[');
                    suffix = format!("]({url})");
                }
            }
            _ => {}
        }
        pending_space = false;
        opened.push(OpenTag { name, suffix });
    }
    while let Some(tag) = opened.pop() {
        output.push_str(&tag.suffix);
    }
    HtmlExtraction {
        title: title.split_whitespace().collect::<Vec<_>>().join(" "),
        markdown: output.trim().to_owned(),
    }
}

fn push_text(
    output: &mut String,
    title: &mut String,
    capture_title: bool,
    in_pre: bool,
    pending_space: &mut bool,
    text: &str,
) {
    if capture_title {
        title.push_str(text);
        return;
    }
    if in_pre {
        output.push_str(text);
        return;
    }
    for character in text.chars() {
        if character.is_whitespace() {
            *pending_space = true;
            continue;
        }
        if *pending_space && !output.is_empty() && !output.ends_with([' ', '\n', '\t']) {
            output.push(' ');
        }
        *pending_space = false;
        output.push(character);
    }
}

fn block_break(output: &mut String) {
    while output.ends_with([' ', '\n', '\t']) {
        output.pop();
    }
    if !output.is_empty() {
        output.push_str("\n\n");
    }
}

fn is_void_element(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_skipped_element(name: &str) -> bool {
    matches!(
        name,
        "script" | "style" | "noscript" | "template" | "svg" | "canvas" | "iframe" | "object"
    )
}

fn find_tag_end(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut quote = None;
    let mut index = start + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\'' | b'"' => {
                if quote == Some(bytes[index]) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(bytes[index]);
                }
            }
            b'>' if quote.is_none() => return Some(index),
            _ => {}
        }
        index += 1;
    }
    None
}

fn attribute<'a>(attributes: &'a str, wanted: &str) -> Option<&'a str> {
    let bytes = attributes.as_bytes();
    let mut index = 0_usize;
    while index < bytes.len() {
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        let start = index;
        while index < bytes.len()
            && !bytes[index].is_ascii_whitespace()
            && !matches!(bytes[index], b'=' | b'/')
        {
            index += 1;
        }
        if start == index {
            index += 1;
            continue;
        }
        let name = &attributes[start..index];
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        let value = if bytes.get(index) == Some(&b'=') {
            index += 1;
            while index < bytes.len() && bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            match bytes.get(index) {
                Some(b'\'' | b'"') => {
                    let quote = bytes[index];
                    index += 1;
                    let value_start = index;
                    while index < bytes.len() && bytes[index] != quote {
                        index += 1;
                    }
                    let value = &attributes[value_start..index];
                    index += usize::from(index < bytes.len());
                    value
                }
                _ => {
                    let value_start = index;
                    while index < bytes.len() && !bytes[index].is_ascii_whitespace() {
                        index += 1;
                    }
                    &attributes[value_start..index]
                }
            }
        } else {
            ""
        };
        if name.eq_ignore_ascii_case(wanted) {
            return Some(value);
        }
    }
    None
}

fn safe_link(base_url: &str, value: &str) -> Option<String> {
    let url = reqwest::Url::parse(base_url)
        .ok()?
        .join(value.trim())
        .ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    Some(url.to_string())
}

fn find_ascii_case_insensitive(text: &str, start: usize, needle: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if needle.len() > bytes.len().saturating_sub(start) {
        return None;
    }
    (start..=bytes.len() - needle.len()).find(|index| {
        bytes[*index..*index + needle.len()]
            .iter()
            .zip(needle.as_bytes())
            .all(|(left, right)| left.eq_ignore_ascii_case(right))
    })
}

fn linear_html_fallback(html: &str) -> HtmlExtraction {
    let mut text = String::new();
    let mut index = 0_usize;
    let mut skip_until = None::<String>;
    while index < html.len() {
        if let Some(name) = &skip_until {
            let closing = format!("</{name}");
            let Some(found) = find_ascii_case_insensitive(html, index, &closing) else {
                break;
            };
            let Some(end) = find_tag_end(html, found) else {
                break;
            };
            index = end + 1;
            skip_until = None;
            continue;
        }
        let Some(relative) = html[index..].find('<') else {
            text.push_str(&decode_entities(&html[index..]));
            break;
        };
        let at = index + relative;
        text.push_str(&decode_entities(&html[index..at]));
        let Some(end) = find_tag_end(html, at) else {
            text.push_str(&decode_entities(&html[at..]));
            break;
        };
        let raw = html[at + 1..end].trim_start_matches('/').trim_start();
        let name: String = raw
            .chars()
            .take_while(|character| character.is_ascii_alphanumeric() || *character == '-')
            .flat_map(char::to_lowercase)
            .collect();
        if is_skipped_element(&name) && !html[at..=end].starts_with("</") {
            skip_until = Some(name);
        } else if matches!(
            name.as_str(),
            "br" | "p" | "div" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "tr"
        ) {
            text.push(' ');
        }
        index = end + 1;
    }
    HtmlExtraction {
        title: String::new(),
        markdown: text.split_whitespace().collect::<Vec<_>>().join(" "),
    }
}

fn decode_entities(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        output.push_str(&rest[..at]);
        let after = &rest[at..];
        let Some(end) = after.find(';').filter(|end| *end <= 32) else {
            output.push('&');
            rest = &rest[at + 1..];
            continue;
        };
        let entity = &after[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            "copy" => Some('©'),
            "reg" => Some('®'),
            "mdash" => Some('—'),
            "ndash" => Some('–'),
            "hellip" => Some('…'),
            "laquo" => Some('«'),
            "raquo" => Some('»'),
            _ => {
                let number = entity.strip_prefix('#').and_then(|number| {
                    if let Some(hex) = number.strip_prefix(['x', 'X']) {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        number.parse::<u32>().ok()
                    }
                });
                number.and_then(char::from_u32)
            }
        };
        if let Some(character) = decoded {
            output.push(character);
            rest = &after[end + 1..];
        } else {
            output.push_str(&after[..=end]);
            rest = &after[end + 1..];
        }
    }
    output.push_str(rest);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_rejects_credentials_unsupported_schemes_and_oversized_urls() {
        for url in [
            "file:///etc/passwd",
            "ftp://example.com/a",
            "https://user:password@example.com/",
            "javascript:alert(1)",
        ] {
            assert!(validate_fetch_url(url, false).is_err(), "{url}");
        }
        let oversized = format!("https://example.com/{}", "a".repeat(8192));
        assert!(validate_fetch_url(&oversized, false).is_err());
        assert!(validate_fetch_url("https://example.com/article", false).is_ok());
    }

    #[test]
    fn a_tainted_redirect_to_an_ungrounded_host_requires_new_approval() {
        let current = reqwest::Url::parse("https://grounded.example/a").unwrap();
        let next = current.join("https://other.example/b").unwrap();
        let options = WebFetchOptions {
            external_taint: true,
            grounded_hosts: vec!["grounded.example".to_owned()],
            ..WebFetchOptions::default()
        };
        assert!(matches!(
            ensure_redirect_allowed(&next, &options),
            Err(WebError::RedirectApprovalRequired { url }) if url == next.as_str()
        ));
        let mut grounded = options.clone();
        grounded.grounded_hosts.push("OTHER.EXAMPLE.".to_owned());
        assert!(ensure_redirect_allowed(&next, &grounded).is_ok());
        grounded.external_taint = false;
        grounded.grounded_hosts.clear();
        assert!(ensure_redirect_allowed(&next, &grounded).is_ok());

        let ipv6 = reqwest::Url::parse("https://[2001:db8::1]/b").unwrap();
        let options = WebFetchOptions {
            external_taint: true,
            grounded_hosts: vec!["[2001:DB8::1]".to_owned()],
            ..WebFetchOptions::default()
        };
        assert!(ensure_redirect_allowed(&ipv6, &options).is_ok());
    }

    #[test]
    fn html_becomes_bounded_markdown_with_safe_links_and_no_script_text() {
        let html = concat!(
            "<!doctype html><html><head><title>A &amp; B</title>",
            "<style>hidden style</style></head><body>",
            "<script>hidden script</script>",
            "<h1>Hello</h1><p>Read <strong>this</strong> &amp; ",
            "<a href='/guide'>the guide</a>.</p>",
            "<img src=\"/pic.png\" alt=\"Picture\">",
            "<pre>let x = 1;\nlet y = 2;</pre>",
            "<a href=\"javascript:alert(1)\">bad link</a>",
            "</body></html>"
        );
        let extracted = extract_html(html, "https://example.com/articles/one");
        assert_eq!(extracted.title, "A & B");
        assert!(
            extracted.markdown.contains("# Hello"),
            "{}",
            extracted.markdown
        );
        assert!(extracted.markdown.contains("**this**"));
        assert!(
            extracted
                .markdown
                .contains("[the guide](https://example.com/guide)")
        );
        assert!(
            extracted
                .markdown
                .contains("![Picture](https://example.com/pic.png)")
        );
        assert!(
            extracted
                .markdown
                .contains("```\nlet x = 1;\nlet y = 2;\n```")
        );
        assert!(!extracted.markdown.contains("hidden"));
        assert!(!extracted.markdown.contains("javascript:"));
    }

    #[test]
    fn malformed_html_and_excessive_dom_nodes_fall_back_without_panicking() {
        let malformed = "<html><title>T</title><body><p>one <b>two<p>three &unknown; </body>";
        let extracted = extract_html(malformed, "https://example.com/");
        assert!(extracted.markdown.contains("one"));
        assert!(extracted.markdown.contains("three"));

        let mut excessive = String::from("<html><body>");
        for _ in 0..=MAX_HTML_NODES {
            excessive.push_str("<div>");
        }
        excessive.push_str("still readable");
        let extracted = extract_html(&excessive, "https://example.com/");
        assert!(extracted.markdown.contains("still readable"));
        assert!(extracted.markdown.len() < excessive.len());
    }

    #[test]
    fn linear_html_fallback_decodes_entities_exactly_once() {
        let extracted = linear_html_fallback("<p>A &amp;amp; B &amp; C &#38;#65; &unknown;</p>");
        assert_eq!(extracted.markdown, "A &amp; B & C &#65; &unknown;");
    }

    #[test]
    fn pagination_counts_unicode_characters_and_caps_the_page_size() {
        let markdown = "a😀b\nc";
        let (page, offset, total, next) = paginate_markdown(markdown, 1, 2);
        assert_eq!(page, "😀b");
        assert_eq!((offset, total, next), (1, 5, Some(3)));
        let (page, _, total, next) = paginate_markdown(markdown, 4, MAX_FETCH_MAX_CHARS + 1);
        assert_eq!(page, "c");
        assert_eq!((total, next), (5, None));
        let (page, offset, _, next) = paginate_markdown(markdown, usize::MAX, 0);
        assert!(page.is_empty());
        assert_eq!((offset, next), (5, None));
    }

    #[tokio::test]
    async fn a_response_larger_than_five_mib_is_refused_while_streaming() {
        let app = axum::Router::new().route(
            "/",
            axum::routing::get(|| async {
                let body = axum::body::Body::from(vec![b'x'; MAX_FETCH_BYTES + 1]);
                ([(CONTENT_TYPE, "text/plain")], body)
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let response = reqwest::Client::new()
            .get(format!("http://{address}/"))
            .send()
            .await
            .unwrap();
        assert!(matches!(
            read_body_limit(response).await,
            Err(WebError::BodyTooLarge)
        ));
        task.abort();
    }
}
