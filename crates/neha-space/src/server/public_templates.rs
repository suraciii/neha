//! Cookie-less public read-only Bot template links on the dedicated public
//! origin.
//!
//! The route never reads the Space record, a Store, or a session: the bearer
//! token names a snapshot object under `public-templates/` only through its
//! SHA-256. A raw token never reaches the database, a log line, or a stored
//! event. The request must carry the configured public-pages origin, and every
//! malformed, unknown, cross-Space, disabled, or missing link answers the same
//! cookie-less 404.
//!
//! A plain browser request receives a self-contained preview page (English or
//! Simplified Chinese from `Accept-Language`) with inline CSS and script only.
//! Every template field is HTML-escaped. A request whose `Accept` names
//! `application/vnd.neha.bot-template+json`, or whose path ends in `/download`,
//! receives the stored canonical `.neha-bot` bytes as an attachment.

use std::fmt::Write as _;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path as PathParams, State};
use axum::http::header::{
    ACCEPT, ACCEPT_LANGUAGE, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH,
    CONTENT_SECURITY_POLICY, CONTENT_TYPE, HOST, REFERRER_POLICY, SET_COOKIE, VARY,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use neha::template::{
    BOT_TEMPLATE_MEDIA_TYPE, BotTemplate, parse_bot_template, template_file_name,
};

use super::SpaceServer;
use super::client::escape_html;

/// The strict document policy a public Bot template preview is served under.
///
/// Inline styles and the copy-link script are the only executable or styled
/// content; every other fetch, form, frame, or base URL stays blocked.
const PUBLIC_TEMPLATE_HTML_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; \
     script-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'; \
     frame-ancestors 'none'";

/// The sandbox a `.neha-bot` download is served under.
const PUBLIC_TEMPLATE_DOWNLOAD_CSP: &str = "default-src 'none'; sandbox";

/// Serves one public Bot template preview under `/t/<token>` on the
/// configured public origin.
pub(super) async fn public_template(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    PathParams(token): PathParams<String>,
) -> Response {
    serve_public_template(server, &headers, &token, false, false).await
}

/// Serves one Space-scoped public Bot template preview under
/// `/t/<space_id>/<token>`.
///
/// A link naming another Space answers the same 404 as an unknown token, so
/// one Space's public route never reveals or serves another's templates.
pub(super) async fn public_template_scoped(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    PathParams((space_id, token)): PathParams<(String, String)>,
) -> Response {
    if space_id != server.plane.space_id {
        return not_found();
    }
    serve_public_template(server, &headers, &token, true, false).await
}

/// Serves one public Bot template's downloadable bytes under
/// `/t/<token>/download`.
pub(super) async fn public_template_download(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    PathParams(token): PathParams<String>,
) -> Response {
    serve_public_template(server, &headers, &token, false, true).await
}

/// Serves one Space-scoped public Bot template's downloadable bytes under
/// `/t/<space_id>/<token>/download`.
pub(super) async fn public_template_download_scoped(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    PathParams((space_id, token)): PathParams<(String, String)>,
) -> Response {
    if space_id != server.plane.space_id {
        return not_found();
    }
    serve_public_template(server, &headers, &token, true, true).await
}

/// Answers one public Bot template request on the configured public origin.
async fn serve_public_template(
    server: Arc<SpaceServer>,
    headers: &HeaderMap,
    token: &str,
    scoped: bool,
    download: bool,
) -> Response {
    let config = &server.plane.config;
    let public_pages = &config.public_pages;
    let enabled = config.public_pages_enabled(server.proxy.deployment());
    let Some(origin) = public_pages.origin.as_deref().filter(|_| enabled) else {
        return not_found();
    };
    let host = headers
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let scheme = if origin.starts_with("https://") {
        "https"
    } else {
        "http"
    };
    if !super::same_authority(origin, host, scheme) {
        return not_found();
    }
    let Some(hash) = super::public_pages::token_hash(token) else {
        return not_found();
    };
    let bytes = match server.blobs.get_public_template(&hash).await {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return not_found(),
        Err(error) if error.is_unavailable() => {
            return plain(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
        }
        Err(_) => return plain(StatusCode::INTERNAL_SERVER_ERROR, "unavailable"),
    };
    // The snapshot was validated before it was published; bytes that no longer
    // parse answer the same opaque 404 instead of serving a broken page.
    let Ok(template) = parse_bot_template(&bytes) else {
        return not_found();
    };
    if download || accepts_template(headers) {
        return template_download(bytes, &template.name);
    }
    let origin = origin.trim_end_matches('/');
    let page_path = if scoped {
        format!("/t/{}/{}", server.plane.space_id, token)
    } else {
        format!("/t/{token}")
    };
    let canonical_url = format!("{origin}{page_path}");
    let download_path = format!("{page_path}/download");
    let locale = page_locale(headers);
    template_page(&template, &canonical_url, &download_path, locale)
}

/// Supported languages for the static public template preview chrome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PageLocale {
    En,
    Zh,
}

/// Chooses English or Simplified Chinese from `Accept-Language`.
///
/// The highest-quality explicit `zh` or `en` tag wins; ties keep the browser's
/// earlier preference, and an absent or unrecognized header defaults to English.
fn page_locale(headers: &HeaderMap) -> PageLocale {
    let mut best: Option<(PageLocale, f32)> = None;
    for raw in headers
        .get_all(ACCEPT_LANGUAGE)
        .iter()
        .filter_map(|value| value.to_str().ok())
    {
        for range in raw.split(',') {
            let mut parts = range.split(';');
            let tag = parts.next().unwrap_or("").trim().to_ascii_lowercase();
            let locale = if tag == "zh" || tag.starts_with("zh-") {
                PageLocale::Zh
            } else if tag == "en" || tag.starts_with("en-") {
                PageLocale::En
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
    best.map_or(PageLocale::En, |(locale, _)| locale)
}

struct PageCopy {
    html_lang: &'static str,
    title_suffix: &'static str,
    default_description: &'static str,
    stats_label: &'static str,
    guidelines: &'static str,
    starter_prompts: &'static str,
    skills: &'static str,
    recommended_plugins: &'static str,
    setup_notes: &'static str,
    use_heading: &'static str,
    copy_import_link: &'static str,
    download_file: &'static str,
    noscript_copy: &'static str,
    import_link_label: &'static str,
    step_1: &'static str,
    step_2: &'static str,
    cli_summary: &'static str,
    copy_cli: &'static str,
    copied_link: &'static str,
    copy_link_fallback: &'static str,
    copied_cli: &'static str,
    copy_cli_fallback: &'static str,
    prompts_heading: &'static str,
    inside_summary: &'static str,
    instructions: &'static str,
    references: &'static str,
    scripts: &'static str,
    script_warning: &'static str,
    empty_inside: &'static str,
    footnote_1: &'static str,
    footnote_2: &'static str,
}

const EN_COPY: PageCopy = PageCopy {
    html_lang: "en",
    title_suffix: "Neha Bot template",
    default_description: "A shareable Bot template for Neha.",
    stats_label: "Template at a glance",
    guidelines: "Guidelines",
    starter_prompts: "Starter prompts",
    skills: "Skills",
    recommended_plugins: "Recommended plugins",
    setup_notes: "Setup notes",
    use_heading: "Use this template",
    copy_import_link: "Copy import link",
    download_file: "Download .neha-bot",
    noscript_copy: "Select the import link below to copy it.",
    import_link_label: "Import link",
    step_1: "Copy the import link above.",
    step_2: "In Neha, choose New Bot and pick From template, then paste the link to import the template.",
    cli_summary: "Import from the command line",
    copy_cli: "Copy command",
    copied_link: "The import link is copied.",
    copy_link_fallback: "Copy the import link shown below.",
    copied_cli: "The command is copied.",
    copy_cli_fallback: "Select the command to copy it.",
    prompts_heading: "You can ask it",
    inside_summary: "What's inside",
    instructions: "Instructions",
    references: "References",
    scripts: "Scripts",
    script_warning: "Importing this template does not run any script. Review each script before you use it.",
    empty_inside: "This template carries its name and description only.",
    footnote_1: "This page is a read-only public snapshot of a shared Bot template. It does not show the original Space, its domain, accounts, other Bots, memory, chats, Files, or Pages.",
    footnote_2: "The template owner can publish a new snapshot to update this page. Importing the template creates a new Bot and does not run scripts or copy credentials, Allow rules, or Automations.",
};

const ZH_COPY: PageCopy = PageCopy {
    html_lang: "zh-CN",
    title_suffix: "Neha Bot 模板",
    default_description: "一份可导入 Neha 的 Bot 模板。",
    stats_label: "模板概览",
    guidelines: "准则",
    starter_prompts: "开场白",
    skills: "技能",
    recommended_plugins: "推荐插件",
    setup_notes: "设置说明",
    use_heading: "使用这份模板",
    copy_import_link: "复制导入链接",
    download_file: "下载 .neha-bot",
    noscript_copy: "请选中下方导入链接手动复制。",
    import_link_label: "导入链接",
    step_1: "复制上方导入链接。",
    step_2: "在 Neha 中点击「新建 Bot → 从模板 → 粘贴链接」，粘贴链接即可创建。",
    cli_summary: "通过命令行导入",
    copy_cli: "复制命令",
    copied_link: "已复制导入链接。",
    copy_link_fallback: "请选中下方链接手动复制。",
    copied_cli: "已复制命令。",
    copy_cli_fallback: "请选中命令手动复制。",
    prompts_heading: "你可以这样问它",
    inside_summary: "包含内容",
    instructions: "指令",
    references: "参考资料",
    scripts: "脚本",
    script_warning: "导入模板不会运行任何脚本，使用前请先检查脚本内容。",
    empty_inside: "这份模板仅包含名称和简介。",
    footnote_1: "这是 Bot 模板的只读公开快照，不会展示原 Space、域名、账号、其他 Bot、记忆、聊天记录、文件或页面。",
    footnote_2: "模板所有者可重新发布快照以更新此页面。导入后会创建一个全新的独立 Bot，不会运行脚本，也不含凭证、审批规则或自动化。",
};

impl PageLocale {
    fn copy(self) -> &'static PageCopy {
        match self {
            Self::En => &EN_COPY,
            Self::Zh => &ZH_COPY,
        }
    }
}

/// Whether the request's `Accept` header explicitly asks for the `.neha.bot`
/// media type.
///
/// Only an explicit media range with a positive quality selects the template
/// bytes; a browser's ordinary `text/html` preference (or an absent header)
/// receives the preview page.
fn accepts_template(headers: &HeaderMap) -> bool {
    headers
        .get_all(ACCEPT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|range| {
            let mut parts = range.split(';');
            let media = parts.next().unwrap_or("").trim();
            if !media.eq_ignore_ascii_case(BOT_TEMPLATE_MEDIA_TYPE) {
                return false;
            }
            let mut quality = 1.0_f32;
            for parameter in parts {
                let Some((name, value)) = parameter.split_once('=') else {
                    continue;
                };
                if name.trim().eq_ignore_ascii_case("q") {
                    quality = value.trim().parse::<f32>().unwrap_or(0.0);
                }
            }
            quality > 0.0
        })
}

/// Builds the downloadable `.neha-bot` response.
fn template_download(bytes: Vec<u8>, name: &str) -> Response {
    let file_name = template_file_name(name);
    let Ok(disposition) = HeaderValue::from_str(&format!("attachment; filename=\"{file_name}\""))
    else {
        return plain(StatusCode::INTERNAL_SERVER_ERROR, "unavailable");
    };
    let length = bytes.len();
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static(BOT_TEMPLATE_MEDIA_TYPE),
    );
    headers.insert(CONTENT_DISPOSITION, disposition);
    headers.insert(CONTENT_LENGTH, HeaderValue::from(length as u64));
    headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(PUBLIC_TEMPLATE_DOWNLOAD_CSP),
    );
    headers.insert(VARY, HeaderValue::from_static("Accept"));
    apply_public_headers(headers);
    headers.remove(SET_COOKIE);
    response
}

/// Builds the self-contained HTML preview response.
fn template_page(
    template: &BotTemplate,
    canonical_url: &str,
    download_path: &str,
    locale: PageLocale,
) -> Response {
    let html = render_public_template_page(template, canonical_url, download_path, locale);
    let mut response = Response::new(Body::from(html));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(PUBLIC_TEMPLATE_HTML_CSP),
    );
    headers.insert(VARY, HeaderValue::from_static("Accept, Accept-Language"));
    apply_public_headers(headers);
    headers.remove(SET_COOKIE);
    response
}

/// Adds the headers every public template response carries.
fn apply_public_headers(headers: &mut HeaderMap) {
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(
        "x-robots-tag",
        HeaderValue::from_static("noindex, nofollow, noarchive"),
    );
    headers.insert(
        CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=30"),
    );
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
}

/// Renders the static read-only public preview page for one template.
///
/// Every template-controlled string is escaped once through [`escape_html`];
/// no template text enters an executable script, a style, or a URL attribute.
fn render_public_template_page(
    template: &BotTemplate,
    canonical_url: &str,
    download_path: &str,
    locale: PageLocale,
) -> String {
    let copy = locale.copy();
    let name = escape_html(&template.name);
    let description = escape_html(&template.description);
    let meta_description = if template.description.trim().is_empty() {
        copy.default_description.to_owned()
    } else {
        description.clone()
    };
    let canonical = escape_html(canonical_url);
    let download_href = escape_html(download_path);

    let mut html = String::with_capacity(16 * 1024);
    let _ = write!(
        html,
        r#"<!doctype html>
<html lang="{lang}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="referrer" content="no-referrer">
<meta name="robots" content="noindex, nofollow, noarchive">
<title>{name} — {title_suffix}</title>
<meta name="description" content="{meta_description}">
<meta property="og:title" content="{name}">
<meta property="og:description" content="{meta_description}">
<meta property="og:type" content="website">
<meta property="og:url" content="{canonical}">
<meta property="og:site_name" content="Neha">
<meta name="twitter:card" content="summary">
<style>{PAGE_CSS}</style>
</head>
<body>
<main class="page">
<header class="identity">
<div class="avatar" aria-hidden="true">
<svg viewBox="0 0 64 64" role="presentation" focusable="false"><rect x="16" y="20" width="32" height="26" rx="8"></rect><path d="M32 12v8"></path><circle cx="32" cy="10" r="2.5"></circle><circle cx="25" cy="33" r="2.5" fill="currentColor" stroke="none"></circle><circle cx="39" cy="33" r="2.5" fill="currentColor" stroke="none"></circle><path d="M25 41h14"></path></svg>
</div>
<div class="identity__copy">
<h1>{name}</h1>
"#,
        lang = copy.html_lang,
        title_suffix = copy.title_suffix,
    );
    if !template.description.trim().is_empty() {
        let _ = writeln!(html, r#"<p class="description">{description}</p>"#);
    }
    let _ = writeln!(html, "</div>");
    let _ = writeln!(html, "</header>");

    let non_zero_stats: Vec<(&str, usize)> = [
        (copy.guidelines, template.guidelines.len()),
        (copy.starter_prompts, template.starter_prompts.len()),
        (copy.skills, template.skills.len()),
        (copy.recommended_plugins, template.recommended_plugins.len()),
        (copy.setup_notes, template.setup_notes.len()),
    ]
    .into_iter()
    .filter(|(_, count)| *count > 0)
    .collect();
    if !non_zero_stats.is_empty() {
        let _ = writeln!(
            html,
            r#"<dl class="stats" aria-label="{label}">"#,
            label = copy.stats_label
        );
        for (label, count) in non_zero_stats {
            let _ = writeln!(
                html,
                r#"<div class="stat"><dt>{label}</dt><dd>{count}</dd></div>"#
            );
        }
        let _ = writeln!(html, "</dl>");
    }

    let _ = write!(
        html,
        r#"<section class="actions" aria-labelledby="actions-heading">
<h2 id="actions-heading">{use_heading}</h2>
<div class="buttons">
<button type="button" id="copy-import-link" class="button button--primary" data-copy-url="{canonical}" data-copied="{copied_link}" data-copy-failed="{copy_link_fallback}">{copy_import_link}</button>
<a class="button button--secondary" href="{download_href}" download>{download_file}</a>
</div>
<p id="copy-status" class="status" role="status" aria-live="polite"></p>
<noscript><p class="status">{noscript_copy}</p></noscript>
<p class="field-label">{import_link_label}</p>
<code id="import-link" class="url">{canonical}</code>
<ol class="steps">
<li>{step_1}</li>
<li>{step_2}</li>
</ol>
<details class="cli-fold">
<summary>{cli_summary}</summary>
<div class="cli-row">
<pre class="cli"><code id="cli-command">neha bot import {canonical}</code></pre>
<button type="button" id="copy-cli-command" class="button button--secondary button--compact" data-copy-text="neha bot import {canonical}" data-copied="{copied_cli}" data-copy-failed="{copy_cli_fallback}">{copy_cli}</button>
</div>
<p id="copy-cli-status" class="status" role="status" aria-live="polite"></p>
</details>
</section>
"#,
        use_heading = copy.use_heading,
        copied_link = copy.copied_link,
        copy_link_fallback = copy.copy_link_fallback,
        copy_import_link = copy.copy_import_link,
        download_file = copy.download_file,
        noscript_copy = copy.noscript_copy,
        import_link_label = copy.import_link_label,
        step_1 = copy.step_1,
        step_2 = copy.step_2,
        cli_summary = copy.cli_summary,
        copied_cli = copy.copied_cli,
        copy_cli_fallback = copy.copy_cli_fallback,
        copy_cli = copy.copy_cli,
    );

    if !template.starter_prompts.is_empty() {
        let _ = writeln!(
            html,
            r#"<section class="prompts" aria-labelledby="prompts-heading">"#
        );
        let _ = writeln!(
            html,
            r#"<h2 id="prompts-heading">{}</h2>"#,
            copy.prompts_heading
        );
        let _ = writeln!(html, r#"<ul class="prompt-list">"#);
        for prompt in &template.starter_prompts {
            let _ = writeln!(html, "<li>{}</li>", escape_html(prompt));
        }
        let _ = writeln!(html, "</ul>");
        let _ = writeln!(html, "</section>");
    }

    render_inside(&mut html, template, copy);

    let _ = write!(
        html,
        r#"<footer class="footnote">
<p>{footnote_1}</p>
<p>{footnote_2}</p>
</footer>
</main>
<script>{COPY_SCRIPT}</script>
</body>
</html>
"#,
        footnote_1 = copy.footnote_1,
        footnote_2 = copy.footnote_2,
    );
    html
}

/// Renders the native `<details>` section that folds every template body.
fn render_inside(html: &mut String, template: &BotTemplate, copy: &PageCopy) {
    let _ = writeln!(html, r#"<details class="inside">"#);
    let _ = writeln!(html, "<summary>{}</summary>", copy.inside_summary);
    let _ = writeln!(html, r#"<div class="inside__content">"#);

    let mut rendered_any = false;
    if let Some(instructions) = template
        .instructions
        .as_deref()
        .filter(|text| !text.trim().is_empty())
    {
        rendered_any = true;
        let instructions = escape_html(instructions);
        let _ = writeln!(html, r#"<section class="inside-section">"#);
        let _ = writeln!(html, "<h3>{}</h3>", copy.instructions);
        let _ = writeln!(html, r#"<div class="prose">{instructions}</div>"#);
        let _ = writeln!(html, "</section>");
    }

    if !template.guidelines.is_empty() {
        rendered_any = true;
        let _ = writeln!(html, r#"<section class="inside-section">"#);
        let _ = writeln!(html, "<h3>{}</h3>", copy.guidelines);
        let _ = writeln!(html, r#"<ul class="guidelines">"#);
        for guideline in &template.guidelines {
            let guideline = escape_html(guideline);
            let _ = writeln!(html, r#"<li class="prose">{guideline}</li>"#);
        }
        let _ = writeln!(html, "</ul>");
        let _ = writeln!(html, "</section>");
    }

    if !template.skills.is_empty() {
        rendered_any = true;
        let _ = writeln!(html, r#"<section class="inside-section">"#);
        let _ = writeln!(html, "<h3>{}</h3>", copy.skills);
        for skill in &template.skills {
            let skill_name = escape_html(&skill.name);
            let skill_description = escape_html(&skill.description);
            let _ = writeln!(html, r#"<article class="skill">"#);
            let _ = writeln!(html, r#"<h4>{skill_name}</h4>"#);
            let _ = writeln!(
                html,
                r#"<p class="skill-description">{skill_description}</p>"#
            );
            if !skill.body.trim().is_empty() {
                let body = escape_html(&skill.body);
                let _ = writeln!(html, r#"<div class="prose">{body}</div>"#);
            }
            if !skill.references.is_empty() {
                let _ = writeln!(html, "<h5>{}</h5>", copy.references);
                for reference in &skill.references {
                    let reference_name = escape_html(&reference.name);
                    let reference_content = escape_html(&reference.content);
                    let _ = writeln!(
                        html,
                        r#"<p class="file-name"><code>{reference_name}</code></p>"#
                    );
                    let _ = writeln!(
                        html,
                        r#"<pre class="source"><code>{reference_content}</code></pre>"#
                    );
                }
            }
            if !skill.scripts.is_empty() {
                let _ = writeln!(html, "<h5>{}</h5>", copy.scripts);
                let _ = writeln!(html, r#"<p class="warning">{}</p>"#, copy.script_warning);
                for script in &skill.scripts {
                    let script_name = escape_html(&script.name);
                    let script_content = escape_html(&script.content);
                    let _ = writeln!(
                        html,
                        r#"<p class="file-name"><code>{script_name}</code></p>"#
                    );
                    let _ = writeln!(
                        html,
                        r#"<pre class="source"><code>{script_content}</code></pre>"#
                    );
                }
            }
            let _ = writeln!(html, "</article>");
        }
        let _ = writeln!(html, "</section>");
    }

    if !template.recommended_plugins.is_empty() {
        rendered_any = true;
        let _ = writeln!(html, r#"<section class="inside-section">"#);
        let _ = writeln!(html, "<h3>{}</h3>", copy.recommended_plugins);
        let _ = writeln!(html, r#"<ul class="plugins">"#);
        for plugin in &template.recommended_plugins {
            let plugin_name = escape_html(&plugin.name);
            if plugin.reason.trim().is_empty() {
                let _ = writeln!(html, r#"<li><strong>{plugin_name}</strong></li>"#);
            } else {
                let reason = escape_html(&plugin.reason);
                let _ = writeln!(
                    html,
                    r#"<li><strong>{plugin_name}</strong><span class="plugin-reason">{reason}</span></li>"#
                );
            }
        }
        let _ = writeln!(html, "</ul>");
        let _ = writeln!(html, "</section>");
    }

    if !template.setup_notes.is_empty() {
        rendered_any = true;
        let _ = writeln!(html, r#"<section class="inside-section">"#);
        let _ = writeln!(html, "<h3>{}</h3>", copy.setup_notes);
        let _ = writeln!(html, r#"<ul class="setup-notes">"#);
        for note in &template.setup_notes {
            let note = escape_html(note);
            let _ = writeln!(html, r#"<li class="prose">{note}</li>"#);
        }
        let _ = writeln!(html, "</ul>");
        let _ = writeln!(html, "</section>");
    }

    if !rendered_any {
        let _ = writeln!(html, r#"<p class="prose">{}</p>"#, copy.empty_inside);
    }
    let _ = writeln!(html, "</div>");
    let _ = writeln!(html, "</details>");
}

fn not_found() -> Response {
    let mut response = plain(StatusCode::NOT_FOUND, "not found");
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn plain(status: StatusCode, body: &'static str) -> Response {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

/// The self-contained paper-and-ink preview styles. No external font or asset
/// is referenced, so the strict document policy permits only inline styles.
const PAGE_CSS: &str = r#"
:root {
  color-scheme: light dark;
  --paper: #f6f5f2;
  --surface: #ffffff;
  --ink: #141414;
  --muted: #4a4a47;
  --line: #d8d6d0;
  --code: #ecebe7;
  --focus: #0877e5;
  --radius: 0.65rem;
}
@media (prefers-color-scheme: dark) {
  :root {
    --paper: #111111;
    --surface: #191919;
    --ink: #f3f2ee;
    --muted: #c2c0b9;
    --line: #3b3b38;
    --code: #222220;
    --focus: #6cb6ff;
  }
}
* { box-sizing: border-box; }
html { font-size: 16px; }
body {
  margin: 0;
  background: var(--paper);
  color: var(--ink);
  font-family: system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif;
  line-height: 1.55;
  -webkit-text-size-adjust: 100%;
}
.page {
  max-width: 46rem;
  margin: 0 auto;
  padding: clamp(1.5rem, 5vw, 3rem) clamp(1rem, 5vw, 2rem) 3rem;
}
.identity {
  display: flex;
  align-items: flex-start;
  gap: clamp(1rem, 3vw, 1.35rem);
}
.avatar {
  flex: 0 0 auto;
  width: 4.5rem;
  height: 4.5rem;
  display: flex;
  align-items: center;
  justify-content: center;
  border: 1px solid var(--line);
  border-radius: 1.25rem;
  background: var(--surface);
  color: var(--ink);
}
.avatar svg {
  width: 2.75rem;
  height: 2.75rem;
  display: block;
  fill: none;
  stroke: currentColor;
  stroke-width: 2;
  stroke-linecap: round;
  stroke-linejoin: round;
}
.identity__copy { min-width: 0; }
h1 {
  margin: 0;
  font-size: clamp(1.75rem, 5vw, 2.25rem);
  line-height: 1.2;
  letter-spacing: -0.015em;
  overflow-wrap: anywhere;
}
.description {
  margin: 0.5rem 0 0;
  color: var(--muted);
  font-size: 1.0625rem;
  overflow-wrap: anywhere;
}
.stats {
  display: flex;
  flex-wrap: wrap;
  gap: 0.75rem 1.75rem;
  margin: 1.75rem 0 0;
  padding: 1rem 0;
  border-top: 1px solid var(--line);
  border-bottom: 1px solid var(--line);
}
.stat {
  min-width: 0;
  display: flex;
  align-items: baseline;
  gap: 0.45rem;
}
.stat dt {
  color: var(--muted);
  font-size: 0.875rem;
  margin: 0;
}
.stat dd {
  margin: 0;
  font-size: 1rem;
  font-weight: 650;
  line-height: 1.2;
}
h2 {
  margin: 0 0 0.75rem;
  font-size: 1.25rem;
  line-height: 1.3;
  letter-spacing: -0.01em;
}
.actions, .prompts { margin-top: 2rem; }
.buttons {
  display: flex;
  flex-wrap: wrap;
  gap: 0.75rem;
  margin-top: 1rem;
}
.button {
  min-height: 44px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  padding: 0.6rem 1rem;
  border: 1px solid var(--ink);
  border-radius: var(--radius);
  font: inherit;
  font-weight: 600;
  line-height: 1.25;
  text-align: center;
  text-decoration: none;
  cursor: pointer;
}
.button--primary { background: var(--ink); color: var(--paper); }
.button--secondary { background: transparent; color: var(--ink); }
.button--compact {
  min-height: 2.35rem;
  padding: 0.4rem 0.75rem;
  font-size: 0.875rem;
  flex: 0 0 auto;
}
.button:focus-visible, summary:focus-visible {
  outline: 2px solid var(--focus);
  outline-offset: 2px;
}
.status {
  min-height: 1.35rem;
  margin: 0.65rem 0 0;
  color: var(--muted);
  font-size: 0.875rem;
}
.field-label {
  margin: 1rem 0 0.3rem;
  color: var(--muted);
  font-size: 0.875rem;
}
code, pre { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; }
.url {
  display: block;
  padding: 0.6rem 0.75rem;
  border-radius: var(--radius);
  background: var(--code);
  font-size: 0.875rem;
  overflow-wrap: anywhere;
  user-select: all;
}
.steps {
  margin: 0.85rem 0 0;
  padding-left: 1.25rem;
}
.steps li + li { margin-top: 0.3rem; }
.cli-fold {
  margin-top: 1rem;
}
.cli-fold > summary {
  cursor: pointer;
  color: var(--muted);
  font-size: 0.875rem;
  padding: 0.25rem 0;
}
.cli-row {
  display: flex;
  align-items: stretch;
  gap: 0.5rem;
  margin-top: 0.45rem;
}
.cli {
  flex: 1 1 auto;
  min-width: 0;
  margin: 0;
  padding: 0.65rem 0.75rem;
  border-radius: var(--radius);
  background: var(--code);
  font-size: 0.875rem;
  overflow-x: auto;
  white-space: pre;
}
.prompt-list, .guidelines, .plugins, .setup-notes {
  margin: 0;
  padding: 0;
  list-style: none;
}
.prompt-list li, .guidelines li, .plugins li, .setup-notes li {
  padding: 0.65rem 0;
  border-bottom: 1px solid var(--line);
  overflow-wrap: anywhere;
}
.prompt-list li:last-child, .guidelines li:last-child,
.plugins li:last-child, .setup-notes li:last-child { border-bottom: 0; }
.inside {
  margin-top: 2rem;
  border-top: 1px solid var(--line);
  padding-top: 1.2rem;
}
.inside > summary {
  cursor: pointer;
  padding: 0.6rem 0;
  font-size: 1.25rem;
  font-weight: 650;
  line-height: 1.3;
  letter-spacing: -0.01em;
}
.inside__content { padding-top: 0.5rem; }
.inside-section { margin-top: 1.5rem; }
.inside-section h3 {
  margin: 0 0 0.5rem;
  font-size: 1.05rem;
  line-height: 1.35;
}
.skill {
  margin-top: 1rem;
  padding-top: 1rem;
  border-top: 1px solid var(--line);
}
.skill:first-of-type { margin-top: 0; padding-top: 0; border-top: 0; }
.skill h4 {
  margin: 0;
  font-size: 1rem;
  line-height: 1.35;
  overflow-wrap: anywhere;
}
.skill h5 {
  margin: 0.9rem 0 0.3rem;
  font-size: 0.875rem;
  color: var(--muted);
}
.skill-description {
  margin: 0.25rem 0 0;
  color: var(--muted);
  overflow-wrap: anywhere;
}
.prose {
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  margin: 0.4rem 0 0;
}
.skill .prose { color: var(--ink); }
.file-name {
  margin: 0.65rem 0 0.25rem;
  color: var(--muted);
  font-size: 0.875rem;
  overflow-wrap: anywhere;
}
.source {
  margin: 0 0 0.75rem;
  padding: 0.75rem;
  border-radius: var(--radius);
  background: var(--code);
  font-size: 0.8125rem;
  line-height: 1.5;
  overflow-x: auto;
  white-space: pre;
  max-width: 100%;
}
.warning {
  margin: 0.35rem 0 0.6rem;
  padding: 0.55rem 0.75rem;
  border-left: 3px solid var(--ink);
  background: var(--code);
  font-size: 0.875rem;
}
.plugins li { display: flex; flex-direction: column; gap: 0.15rem; }
.plugin-reason { color: var(--muted); overflow-wrap: anywhere; }
.footnote {
  margin-top: 2.5rem;
  padding-top: 1rem;
  border-top: 1px solid var(--line);
  color: var(--muted);
  font-size: 0.875rem;
}
.footnote p { margin: 0; }
.footnote p + p { margin-top: 0.5rem; }
@media (max-width: 30rem) {
  .identity { flex-direction: column; }
  .buttons { flex-direction: column; align-items: stretch; }
  .cli-row { flex-direction: column; }
  .button--compact { min-height: 44px; }
}
"#;

/// The inline copy behavior for the import link and CLI command. It reads
/// escaped data attributes and reports success or a visible fallback; no
/// template field is interpolated into executable code.
const COPY_SCRIPT: &str = r#"(function () {
  function wire(button, status, value, copied, fallback) {
    if (!button || !value) { return; }
    function report(message) {
      if (status) { status.textContent = message; }
    }
    button.addEventListener("click", function () {
      if (!navigator.clipboard || typeof navigator.clipboard.writeText !== "function") {
        report(fallback);
        return;
      }
      navigator.clipboard.writeText(value).then(function () {
        report(copied);
      }, function () {
        report(fallback);
      });
    });
  }
  var linkBtn = document.getElementById("copy-import-link");
  var link = document.getElementById("import-link");
  if (linkBtn && link) {
    wire(
      linkBtn,
      document.getElementById("copy-status"),
      linkBtn.getAttribute("data-copy-url") || link.textContent || "",
      linkBtn.getAttribute("data-copied") || "",
      linkBtn.getAttribute("data-copy-failed") || ""
    );
  }
  var cliBtn = document.getElementById("copy-cli-command");
  var cli = document.getElementById("cli-command");
  if (cliBtn && cli) {
    wire(
      cliBtn,
      document.getElementById("copy-cli-status"),
      cliBtn.getAttribute("data-copy-text") || cli.textContent || "",
      cliBtn.getAttribute("data-copied") || "",
      cliBtn.getAttribute("data-copy-failed") || ""
    );
  }
})();"#;

#[cfg(test)]
mod tests {
    use super::*;

    use axum::http::Request;
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use neha::id::Id;
    use neha::template::{
        BOT_TEMPLATE_FORMAT, BOT_TEMPLATE_VERSION, BotTemplatePlugin, BotTemplateReference,
        BotTemplateSkill, BotTemplateSkillScript,
    };
    use tower::ServiceExt as _;

    use crate::home::Home;

    const RAW_TOKEN: [u8; 32] = [0x5a; 32];

    async fn public_templates_server(
        origin: Option<&str>,
        allow: bool,
    ) -> (tempfile::TempDir, crate::OpeningSpace) {
        let directory = tempfile::tempdir().unwrap();
        let mut config = String::new();
        if let Some(origin) = origin {
            config.push_str(&format!(
                "[public_pages]\norigin = \"{origin}\"\nallow_public_page_links = {allow}\n"
            ));
        }
        if !config.is_empty() {
            std::fs::write(directory.path().join("config.toml"), config).unwrap();
        }
        let home = Home::open(directory.path()).unwrap();
        let mut options = crate::server::SpaceOptions::from_env(home).unwrap();
        options.public_url = Some("https://space.example.com".to_owned());
        options.proxy = neha_net::proxy::ProxyConfig::standalone_for_test();
        options.workers = crate::config::WorkerPlan::LocalOnly;
        options.database_plan = Some(crate::config::DatabasePlan::Sqlite);
        options.delegated = None;
        let opened = crate::OpeningSpace::open(options).await.unwrap();
        (directory, opened)
    }

    fn template_json(name: &str, description: &str) -> BotTemplate {
        BotTemplate {
            format: BOT_TEMPLATE_FORMAT.to_owned(),
            version: BOT_TEMPLATE_VERSION,
            name: name.to_owned(),
            description: description.to_owned(),
            picture: None,
            instructions: None,
            guidelines: Vec::new(),
            starter_prompts: Vec::new(),
            skills: Vec::new(),
            recommended_plugins: Vec::new(),
            setup_notes: Vec::new(),
        }
    }

    fn sample_template() -> BotTemplate {
        BotTemplate {
            name: "Cart helper".to_owned(),
            description: "Helps with shopping lists.".to_owned(),
            instructions: Some("Keep answers short.".to_owned()),
            guidelines: vec!["Ask before ordering.".to_owned()],
            starter_prompts: vec![
                "Plan a week of meals.".to_owned(),
                "Compare two prices.".to_owned(),
            ],
            skills: vec![BotTemplateSkill {
                name: "price-check".to_owned(),
                description: "Checks prices.".to_owned(),
                body: "Compare the unit price.".to_owned(),
                references: vec![BotTemplateReference {
                    name: "pricing.md".to_owned(),
                    content: "Reference text.".to_owned(),
                }],
                scripts: vec![BotTemplateSkillScript {
                    name: "lookup.py".to_owned(),
                    content: "print('lookup')\n".to_owned(),
                }],
            }],
            recommended_plugins: vec![BotTemplatePlugin {
                plugin_id: "office".to_owned(),
                name: "Office".to_owned(),
                reason: "Reads spreadsheets.".to_owned(),
            }],
            setup_notes: vec!["Connect a browser after import.".to_owned()],
            ..template_json("Cart helper", "Helps with shopping lists.")
        }
    }

    fn evil_template() -> BotTemplate {
        BotTemplate {
            name: r#"Evil <script>alert("name")</script> " onmouseover="x"#.to_owned(),
            description: r#"</title><script>alert(1)</script> & "quoted" 'single'"#.to_owned(),
            instructions: Some("<img src=x onerror=alert(2)> javascript:alert(3)".to_owned()),
            guidelines: vec![
                "<script>alert(4)</script>".to_owned(),
                r#"" onmouseover="alert(5)"#.to_owned(),
            ],
            starter_prompts: vec!["<script>alert(6)</script>".to_owned()],
            skills: vec![BotTemplateSkill {
                name: "evil-skill".to_owned(),
                description: r#"<b onmouseover="alert(7)">desc</b>"#.to_owned(),
                body: "<script>alert(8)</script>".to_owned(),
                references: vec![BotTemplateReference {
                    name: "evil.md".to_owned(),
                    content: "</pre><script>alert(9)</script>".to_owned(),
                }],
                scripts: vec![BotTemplateSkillScript {
                    name: "evil.js".to_owned(),
                    content: "</script><script>alert(10)</script>\n// javascript:alert(11)"
                        .to_owned(),
                }],
            }],
            recommended_plugins: vec![BotTemplatePlugin {
                plugin_id: "evil-plugin".to_owned(),
                name: "</strong><script>alert(12)</script>".to_owned(),
                reason: r#"" onmouseover="alert(13)"#.to_owned(),
            }],
            setup_notes: vec!["<svg onload=alert(14)>".to_owned()],
            ..template_json("Evil", "Evil.")
        }
    }

    async fn store_template(
        server: &crate::server::SpaceServer,
        template: &BotTemplate,
    ) -> (String, Vec<u8>) {
        let token = URL_SAFE_NO_PAD.encode(RAW_TOKEN);
        let hash = neha::blob::digest(&RAW_TOKEN);
        let bytes = template.to_canonical_bytes().unwrap();
        server
            .blobs
            .put_public_template(&hash, &bytes)
            .await
            .unwrap();
        (token, bytes)
    }

    fn request(
        method: axum::http::Method,
        path: &str,
        host: &str,
        accept: Option<&str>,
    ) -> Request<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(HOST, host);
        if let Some(accept) = accept {
            builder = builder.header(ACCEPT, accept);
        }
        let mut request = builder.body(Body::empty()).unwrap();
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                [127, 0, 0, 1],
                12345,
            ))));
        request
    }

    fn get(path: &str, host: &str, accept: Option<&str>) -> Request<Body> {
        request(axum::http::Method::GET, path, host, accept)
    }

    fn head(path: &str, host: &str, accept: Option<&str>) -> Request<Body> {
        request(axum::http::Method::HEAD, path, host, accept)
    }

    async fn body_string(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), 256 * 1024)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn a_public_template_page_is_a_cookie_less_read_only_preview() {
        let (_directory, opened) =
            public_templates_server(Some("https://pages.example.com"), true).await;
        let server = opened.server().clone();
        let (token, _bytes) = store_template(&server, &sample_template()).await;
        let app = server.router();

        let response = app
            .clone()
            .oneshot(get(
                &format!("/t/{token}"),
                "pages.example.com",
                Some("text/html,application/xhtml+xml"),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        assert_eq!(headers[CONTENT_TYPE], "text/html; charset=utf-8");
        let csp = headers[CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(csp.contains("default-src 'none'"), "{csp}");
        assert!(csp.contains("style-src 'unsafe-inline'"), "{csp}");
        assert!(csp.contains("script-src 'unsafe-inline'"), "{csp}");
        assert!(csp.contains("img-src data:"), "{csp}");
        assert!(csp.contains("base-uri 'none'"), "{csp}");
        assert!(csp.contains("form-action 'none'"), "{csp}");
        assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
        assert_eq!(headers[REFERRER_POLICY], "no-referrer");
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert_eq!(headers["x-robots-tag"], "noindex, nofollow, noarchive");
        assert_eq!(headers[CACHE_CONTROL], "public, max-age=30");
        assert_eq!(headers[VARY], "Accept, Accept-Language");
        assert!(headers.get(SET_COOKIE).is_none());

        let html = body_string(response).await;
        let canonical = format!("https://pages.example.com/t/{token}");
        assert!(html.contains(r#"<html lang="en">"#));
        assert!(html.contains("<title>Cart helper — Neha Bot template</title>"));
        assert!(html.contains(r#"<meta name="description" content="Helps with shopping lists.">"#));
        assert!(html.contains(r#"<meta property="og:title" content="Cart helper">"#));
        assert!(
            html.contains(
                r#"<meta property="og:description" content="Helps with shopping lists.">"#
            )
        );
        assert!(html.contains(r#"<meta property="og:type" content="website">"#));
        assert!(html.contains(&format!(
            r#"<meta property="og:url" content="{canonical}">"#
        )));
        assert!(html.contains(r#"<meta name="twitter:card" content="summary">"#));
        assert!(html.contains("Copy import link"));
        assert!(html.contains(r#"aria-live="polite""#));
        assert!(html.contains(&format!(r#"data-copy-url="{canonical}""#)));
        assert!(html.contains(&format!(
            r#"<code id="import-link" class="url">{canonical}</code>"#
        )));
        assert!(html.contains(&format!("href=\"/t/{token}/download\"")));
        assert!(html.contains("Download .neha-bot"));
        assert!(html.contains(r#"<details class="cli-fold">"#));
        assert!(html.contains("<summary>Import from the command line</summary>"));
        assert!(html.contains(&format!(
            r#"<code id="cli-command">neha bot import {canonical}</code>"#
        )));
        assert!(html.contains(&format!(r#"data-copy-text="neha bot import {canonical}""#)));
        assert!(html.contains("You can ask it"));
        assert!(html.contains("Plan a week of meals."));
        assert!(html.contains("Compare two prices."));
        assert!(html.contains("<details class=\"inside\">"));
        assert!(html.contains("<summary>What's inside</summary>"));
        assert!(html.contains("<h3>Instructions</h3>"));
        assert!(html.contains("Keep answers short."));
        assert!(html.contains("<h3>Guidelines</h3>"));
        assert!(html.contains("Ask before ordering."));
        assert!(html.contains("<h3>Skills</h3>"));
        assert!(html.contains("price-check"));
        assert!(html.contains("Checks prices."));
        assert!(html.contains("Compare the unit price."));
        assert!(html.contains("References"));
        assert!(html.contains("pricing.md"));
        assert!(html.contains("Reference text."));
        assert!(html.contains("Scripts"));
        assert!(html.contains("Importing this template does not run any script."));
        assert!(html.contains("lookup.py"));
        assert!(html.contains("print(&#39;lookup&#39;)"));
        assert!(html.contains("<h3>Recommended plugins</h3>"));
        assert!(html.contains("Office"));
        assert!(html.contains("Reads spreadsheets."));
        assert!(html.contains("<h3>Setup notes</h3>"));
        assert!(html.contains("Connect a browser after import."));
        assert!(html.contains("read-only public snapshot"));
        assert!(html.contains("does not show the original Space"));
        assert!(html.contains("publish a new snapshot"));
        for forbidden in [
            "<script src",
            "<link rel=\"stylesheet\"",
            "src=\"http",
            "url(http",
        ] {
            assert!(!html.contains(forbidden), "{forbidden}");
        }

        // The Space-scoped shape renders the same snapshot with its own
        // canonical link, download path, and CLI command.
        let space_id = server.plane.space_id.clone();
        let scoped_path = format!("/t/{space_id}/{token}");
        let response = app
            .clone()
            .oneshot(get(&scoped_path, "pages.example.com", Some("text/html")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let html = body_string(response).await;
        let scoped_url = format!("https://pages.example.com{scoped_path}");
        assert!(html.contains(&format!(
            r#"<meta property="og:url" content="{scoped_url}">"#
        )));
        assert!(html.contains(&format!(r#"href="{scoped_path}/download""#)));
        assert!(html.contains(&format!(
            r#"<code id="cli-command">neha bot import {scoped_url}</code>"#
        )));
    }

    #[tokio::test]
    async fn public_template_negotiates_stored_bytes_and_download_headers() {
        let (_directory, opened) =
            public_templates_server(Some("https://pages.example.com"), true).await;
        let server = opened.server().clone();
        let (token, bytes) = store_template(&server, &sample_template()).await;
        let app = server.router();

        let response = app
            .clone()
            .oneshot(get(
                &format!("/t/{token}"),
                "pages.example.com",
                Some(BOT_TEMPLATE_MEDIA_TYPE),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        assert_eq!(headers[CONTENT_TYPE], BOT_TEMPLATE_MEDIA_TYPE);
        assert_eq!(
            headers[CONTENT_DISPOSITION],
            "attachment; filename=\"Cart-helper.neha-bot\""
        );
        assert_eq!(headers[CONTENT_LENGTH], bytes.len().to_string());
        assert_eq!(
            headers[CONTENT_SECURITY_POLICY],
            PUBLIC_TEMPLATE_DOWNLOAD_CSP
        );
        assert_eq!(headers[REFERRER_POLICY], "no-referrer");
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert_eq!(headers["x-robots-tag"], "noindex, nofollow, noarchive");
        assert_eq!(headers[CACHE_CONTROL], "public, max-age=30");
        assert_eq!(headers[VARY], "Accept");
        assert!(headers.get(SET_COOKIE).is_none());
        let served = axum::body::to_bytes(response.into_body(), 256 * 1024)
            .await
            .unwrap();
        assert_eq!(served.as_ref(), bytes.as_slice());

        // An explicit media range with a positive quality selects the bytes;
        // q=0 is refused and the browser receives the HTML preview.
        let response = app
            .clone()
            .oneshot(get(
                &format!("/t/{token}"),
                "pages.example.com",
                Some("text/html;q=0.9, application/vnd.neha.bot-template+json;q=0.8"),
            ))
            .await
            .unwrap();
        assert_eq!(response.headers()[CONTENT_TYPE], BOT_TEMPLATE_MEDIA_TYPE);
        let served = axum::body::to_bytes(response.into_body(), 256 * 1024)
            .await
            .unwrap();
        assert_eq!(served.as_ref(), bytes.as_slice());

        let response = app
            .clone()
            .oneshot(get(
                &format!("/t/{token}"),
                "pages.example.com",
                Some("application/vnd.neha.bot-template+json; q=0, text/html"),
            ))
            .await
            .unwrap();
        assert_eq!(response.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
        assert!(body_string(response).await.contains("Copy import link"));

        // `/download` returns the canonical bytes whatever the Accept header.
        for path in [
            format!("/t/{token}/download"),
            format!("/t/{}/{token}/download", server.plane.space_id),
        ] {
            let response = app
                .clone()
                .oneshot(get(&path, "pages.example.com", Some("text/html")))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert_eq!(response.headers()[CONTENT_TYPE], BOT_TEMPLATE_MEDIA_TYPE);
            assert_eq!(
                response.headers()[CONTENT_DISPOSITION],
                "attachment; filename=\"Cart-helper.neha-bot\""
            );
            assert!(response.headers().get(SET_COOKIE).is_none());
            let served = axum::body::to_bytes(response.into_body(), 256 * 1024)
                .await
                .unwrap();
            assert_eq!(served.as_ref(), bytes.as_slice(), "{path}");
        }

        // HEAD reaches the GET handlers and carries no body.
        let response = app
            .clone()
            .oneshot(head(&format!("/t/{token}"), "pages.example.com", None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
        assert!(response.headers().get(SET_COOKIE).is_none());
        let served = axum::body::to_bytes(response.into_body(), 256 * 1024)
            .await
            .unwrap();
        assert!(served.is_empty(), "HEAD carries no body");

        let response = app
            .clone()
            .oneshot(head(
                &format!("/t/{token}/download"),
                "pages.example.com",
                None,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[CONTENT_TYPE], BOT_TEMPLATE_MEDIA_TYPE);
        assert_eq!(
            response.headers()[CONTENT_DISPOSITION],
            "attachment; filename=\"Cart-helper.neha-bot\""
        );
        let served = axum::body::to_bytes(response.into_body(), 256 * 1024)
            .await
            .unwrap();
        assert!(served.is_empty(), "HEAD carries no body");
    }

    #[tokio::test]
    async fn public_template_errors_share_one_opaque_cookie_less_404() {
        let (_directory, opened) =
            public_templates_server(Some("https://pages.example.com"), true).await;
        let server = opened.server().clone();
        let (token, _bytes) = store_template(&server, &sample_template()).await;
        let app = server.router();
        let space_id = server.plane.space_id.clone();
        let other = Id::new().to_string();
        let unknown = URL_SAFE_NO_PAD.encode([0x77_u8; 32]);

        for (path, host) in [
            (format!("/t/{token}"), "space.example.com".to_owned()),
            (format!("/t/{token}"), "other.example.com".to_owned()),
            ("/t/short".to_owned(), "pages.example.com".to_owned()),
            (
                format!("/t/{}", "A".repeat(43)),
                "pages.example.com".to_owned(),
            ),
            (format!("/t/{unknown}"), "pages.example.com".to_owned()),
            (
                format!("/t/{other}/{token}"),
                "pages.example.com".to_owned(),
            ),
            (
                format!("/t/{space_id}/{token}"),
                "space.example.com".to_owned(),
            ),
            (format!("/t/{token}/extra"), "pages.example.com".to_owned()),
            (
                format!("/t/{space_id}/{token}/extra"),
                "pages.example.com".to_owned(),
            ),
            (
                format!("/t/{token}/download/extra"),
                "pages.example.com".to_owned(),
            ),
            ("/t/".to_owned(), "pages.example.com".to_owned()),
            ("/t".to_owned(), "pages.example.com".to_owned()),
            ("/api/me".to_owned(), "pages.example.com".to_owned()),
        ] {
            let response = app
                .clone()
                .oneshot(get(&path, &host, Some("text/html")))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{host} {path}");
            assert!(
                response.headers().get(SET_COOKIE).is_none(),
                "{host} {path}"
            );
            assert_eq!(
                response.headers()[CACHE_CONTROL],
                "no-store",
                "{host} {path}"
            );
        }

        // A request with no Host header is refused the same opaque way.
        let mut request = Request::builder()
            .uri(format!("/t/{token}"))
            .body(Body::empty())
            .unwrap();
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                [127, 0, 0, 1],
                12345,
            ))));
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(response.headers().get(SET_COOKIE).is_none());
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    }

    #[tokio::test]
    async fn public_templates_need_the_public_pages_origin_and_switch() {
        for (origin, allow) in [(Some("https://pages.example.com"), false), (None, false)] {
            let (_directory, opened) = public_templates_server(origin, allow).await;
            let server = opened.server().clone();
            let (token, _bytes) = store_template(&server, &sample_template()).await;
            let response = server
                .router()
                .oneshot(get(
                    &format!("/t/{token}"),
                    "pages.example.com",
                    Some("text/html"),
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{origin:?}");
            assert!(response.headers().get(SET_COOKIE).is_none());
            assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        }
    }

    #[tokio::test]
    async fn public_template_html_escapes_every_field_and_the_download_name() {
        let (_directory, opened) =
            public_templates_server(Some("https://pages.example.com"), true).await;
        let server = opened.server().clone();
        let template = evil_template();
        let expected_file_name = template_file_name(&template.name);
        let (token, _bytes) = store_template(&server, &template).await;
        let app = server.router();

        let response = app
            .clone()
            .oneshot(get(
                &format!("/t/{token}"),
                "pages.example.com",
                Some("text/html"),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let html = body_string(response).await;

        for raw in [
            "<script>alert(",
            "</title><script",
            "\" onmouseover=\"",
            "<img src=x",
            "<b onmouseover",
            "<svg onload",
            "</pre><script",
            "</strong><script",
            "href=\"javascript:",
            "src=\"javascript:",
            "onmouseover=\"alert(",
        ] {
            assert!(!html.contains(raw), "raw injection survived: {raw:?}");
        }
        assert_eq!(html.matches("<script").count(), 1, "only the copy script");
        assert_eq!(html.matches("</script>").count(), 1);
        assert_eq!(html.matches("<style").count(), 1, "only the inline style");
        assert_eq!(html.matches("<svg").count(), 1, "only the avatar glyph");
        assert_eq!(html.matches("<img").count(), 0);

        for escaped in [
            r#"Evil &lt;script&gt;alert(&quot;name&quot;)&lt;/script&gt; &quot; onmouseover=&quot;x"#,
            r#"&lt;/title&gt;&lt;script&gt;alert(1)&lt;/script&gt; &amp; &quot;quoted&quot; &#39;single&#39;"#,
            "&lt;img src=x onerror=alert(2)&gt; javascript:alert(3)",
            "&lt;script&gt;alert(4)&lt;/script&gt;",
            r#"&quot; onmouseover=&quot;alert(5)"#,
            "&lt;script&gt;alert(6)&lt;/script&gt;",
            r#"&lt;b onmouseover=&quot;alert(7)&quot;&gt;desc&lt;/b&gt;"#,
            "&lt;script&gt;alert(8)&lt;/script&gt;",
            "&lt;/pre&gt;&lt;script&gt;alert(9)&lt;/script&gt;",
            "&lt;/script&gt;&lt;script&gt;alert(10)&lt;/script&gt;",
            "&lt;/strong&gt;&lt;script&gt;alert(12)&lt;/script&gt;",
            "&lt;svg onload=alert(14)&gt;",
        ] {
            assert!(html.contains(escaped), "escaped field missing: {escaped}");
        }

        // The download header uses the shared safe file-name rule and cannot
        // be split or re-quoted by a template name.
        assert!(
            expected_file_name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric()
                    || byte == b'-'
                    || byte == b'_'
                    || byte == b'.')
        );
        let response = app
            .clone()
            .oneshot(get(
                &format!("/t/{token}"),
                "pages.example.com",
                Some(BOT_TEMPLATE_MEDIA_TYPE),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let disposition = response.headers()[CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            disposition,
            format!("attachment; filename=\"{expected_file_name}\"")
        );
        let file_name = disposition
            .strip_prefix("attachment; filename=\"")
            .and_then(|rest| rest.strip_suffix('"'))
            .unwrap();
        assert!(
            !file_name.contains(['"', '<', '>', ';', '\r', '\n', '/', '\\']),
            "{file_name:?}"
        );
    }

    #[tokio::test]
    async fn public_template_omits_starter_prompts_and_empty_sections() {
        let (_directory, opened) =
            public_templates_server(Some("https://pages.example.com"), true).await;
        let server = opened.server().clone();
        let template = template_json("Quiet helper", "");
        let (token, _bytes) = store_template(&server, &template).await;
        let response = server
            .router()
            .oneshot(get(
                &format!("/t/{token}"),
                "pages.example.com",
                Some("text/html"),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let html = body_string(response).await;
        assert!(!html.contains("You can ask it"));
        assert!(!html.contains(r#"<dl class="stats""#));
        assert!(html.contains("<summary>What's inside</summary>"));
        assert!(html.contains("This template carries its name and description only."));
        for section in [
            "<h3>Instructions</h3>",
            "<h3>Guidelines</h3>",
            "<h3>Skills</h3>",
            "<h3>Recommended plugins</h3>",
            "<h3>Setup notes</h3>",
        ] {
            assert!(!html.contains(section), "{section}");
        }
        assert!(
            html.contains(
                r#"<meta name="description" content="A shareable Bot template for Neha.">"#
            )
        );
        assert!(!html.contains(r#"<p class="description">"#));
    }

    #[tokio::test]
    async fn public_template_omits_zero_stats_and_localizes_from_accept_language() {
        let (_directory, opened) =
            public_templates_server(Some("https://pages.example.com"), true).await;
        let server = opened.server().clone();
        let mut template = sample_template();
        template.recommended_plugins.clear();
        template.setup_notes.clear();
        let (token, _bytes) = store_template(&server, &template).await;
        let app = server.router();

        // English omits zero-count stats instead of rendering "0".
        let response = app
            .clone()
            .oneshot(get(
                &format!("/t/{token}"),
                "pages.example.com",
                Some("text/html"),
            ))
            .await
            .unwrap();
        let en_html = body_string(response).await;
        assert!(en_html.contains("<dt>Guidelines</dt><dd>1</dd>"));
        assert!(!en_html.contains("<dt>Recommended plugins</dt>"));
        assert!(!en_html.contains("<dt>Setup notes</dt>"));

        // Simplified Chinese Accept-Language renders Chinese chrome and Vary header.
        let mut zh_request = get(
            &format!("/t/{token}"),
            "pages.example.com",
            Some("text/html"),
        );
        zh_request.headers_mut().insert(
            ACCEPT_LANGUAGE,
            HeaderValue::from_static("zh-CN,zh;q=0.9,en;q=0.8"),
        );
        let response = app.clone().oneshot(zh_request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[VARY], "Accept, Accept-Language");
        let zh_html = body_string(response).await;
        assert!(zh_html.contains(r#"<html lang="zh-CN">"#));
        assert!(zh_html.contains("<title>Cart helper — Neha Bot 模板</title>"));
        assert!(zh_html.contains("复制导入链接"));
        assert!(zh_html.contains("下载 .neha-bot"));
        assert!(zh_html.contains("<summary>通过命令行导入</summary>"));
        assert!(zh_html.contains("你可以这样问它"));
        assert!(zh_html.contains("<summary>包含内容</summary>"));
        assert!(!zh_html.contains("<dt>推荐插件</dt>"));

        // Explicit higher-quality English beats Chinese, and invalid q-values
        // (q=0 or q>1) are ignored.
        for header in ["zh-CN;q=0.5, en-US;q=0.9", "zh-CN;q=0, en", "zh-CN;q=1.5"] {
            let mut req = get(
                &format!("/t/{token}"),
                "pages.example.com",
                Some("text/html"),
            );
            req.headers_mut()
                .insert(ACCEPT_LANGUAGE, HeaderValue::from_static(header));
            let response = app.clone().oneshot(req).await.unwrap();
            let html = body_string(response).await;
            assert!(html.contains(r#"<html lang="en">"#), "{header}");
            assert!(html.contains("Copy import link"), "{header}");
        }
    }

    #[test]
    fn terminology_hygiene() {
        let fields = [
            ZH_COPY.html_lang,
            ZH_COPY.title_suffix,
            ZH_COPY.default_description,
            ZH_COPY.stats_label,
            ZH_COPY.guidelines,
            ZH_COPY.starter_prompts,
            ZH_COPY.skills,
            ZH_COPY.recommended_plugins,
            ZH_COPY.setup_notes,
            ZH_COPY.use_heading,
            ZH_COPY.copy_import_link,
            ZH_COPY.download_file,
            ZH_COPY.noscript_copy,
            ZH_COPY.import_link_label,
            ZH_COPY.step_1,
            ZH_COPY.step_2,
            ZH_COPY.cli_summary,
            ZH_COPY.copy_cli,
            ZH_COPY.copied_link,
            ZH_COPY.copy_link_fallback,
            ZH_COPY.copied_cli,
            ZH_COPY.copy_cli_fallback,
            ZH_COPY.prompts_heading,
            ZH_COPY.inside_summary,
            ZH_COPY.instructions,
            ZH_COPY.references,
            ZH_COPY.scripts,
            ZH_COPY.script_warning,
            ZH_COPY.empty_inside,
            ZH_COPY.footnote_1,
            ZH_COPY.footnote_2,
        ];
        for forbidden in ["允许规则", "账户", "\u{51ED}\u{636E}", "接管", "子智能体"] {
            for field in fields {
                assert!(!field.contains(forbidden), "{forbidden} in {field}");
            }
        }
        assert!(ZH_COPY.footnote_2.contains("审批规则"));
    }
}
