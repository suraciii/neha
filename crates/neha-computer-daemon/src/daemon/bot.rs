//! The Bot CLI commands a Hosted Worker's shell runs.
//!
//! A Bot's shell has no sign-in: it carries a short-lived run token and the
//! Space address in `NEHA_BOT_TOKEN` and `NEHA_SPACE_URL`, and acts only
//! through the `/api/bot/*` endpoints. The multicall `neha-worker` binary
//! exposes exactly the commands the system prompt names — `guide [<name>]` for
//! the read-only built-in guides, `library list`, `file get`, `file put`,
//! `audio transcribe`, `chat send --file`, `chat export`, `page get`,
//! `page save --file`, and the read-only pulls `board read`, `task list`,
//! `task get`, `thread list`, and `thread read` (with `--before-seq` paging) — so a Worker
//! image can leave the whole Space, database, and HTTP server stack out.
//!
//! The contracts are the same as `neha-app`'s Bot session: the same endpoints,
//! the same bounds, and the same refusal messages. `specs/client/cli.md` owns
//! the scoped Bot shell boundary.

use std::fs;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use neha::id::Id;
use neha::seq::Seq;
use neha::surface::FileSummary;
use serde_json::Value;

use super::SPACE_UNREACHABLE;
use super::config::BotBridge;
use super::endpoints;

/// One command family allowed inside a Bot's Run-scoped shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotCliFamily {
    /// Top-level command name (e.g. `"chat"`, `"guide"`).
    pub name: &'static str,
    /// Allowed subcommands under this family; empty means the family takes no subcommand (`guide`).
    pub subcommands: &'static [&'static str],
    /// Accepted subcommand aliases under this family (e.g. `"download"` for `page get`).
    pub aliases: &'static [&'static str],
}

/// Authoritative catalog of every command family permitted inside a Bot shell.
///
/// Both `neha-worker` and `neha-app` enforce and document this exact list so
/// Hosted Workers and Local Computers expose one identical Bot CLI contract.
pub const BOT_CLI_FAMILIES: &[BotCliFamily] = &[
    BotCliFamily {
        name: "guide",
        subcommands: &[],
        aliases: &[],
    },
    BotCliFamily {
        name: "library",
        subcommands: &["list"],
        aliases: &[],
    },
    BotCliFamily {
        name: "file",
        subcommands: &["get", "put"],
        aliases: &[],
    },
    BotCliFamily {
        name: "audio",
        subcommands: &["transcribe"],
        aliases: &[],
    },
    BotCliFamily {
        name: "chat",
        subcommands: &["send", "export"],
        aliases: &[],
    },
    BotCliFamily {
        name: "page",
        subcommands: &["get", "save"],
        aliases: &["download"],
    },
    BotCliFamily {
        name: "board",
        subcommands: &["read"],
        aliases: &[],
    },
    BotCliFamily {
        name: "task",
        subcommands: &["list", "get"],
        aliases: &[],
    },
    BotCliFamily {
        name: "thread",
        subcommands: &["list", "read"],
        aliases: &[],
    },
];

/// Authoritative one-line syntax summary for the 14 Bot shell commands.
///
/// Shared by `neha-worker --help` and `NEHA_BOT_TOKEN=... neha --help`.
pub const BOT_CLI_SYNTAX_LINES: &[&str] = &[
    "neha guide [<name-or-reference>]",
    "neha library list [--json]",
    "neha file get <id> [--out <path>]",
    "neha file put [--json] <path>",
    "neha audio transcribe <file> [--timestamps] [--language <code>] [--model <name>] [--json]",
    "neha chat send --file <path> [--chat <id>] [text]",
    "neha chat export [--out <path>]",
    "neha page get <id> [--out <path>]",
    "neha page save --file <path> --title <title> [--page <id>]",
    "neha board read [--json] [--no-canvas]",
    "neha task list [--json]",
    "neha task get <id> [--tail <n>] [--json]",
    "neha thread list [--limit <n>] [--before-seq <seq>] [--json]",
    "neha thread read <id> [--tail <n>] [--before-seq <seq>] [--json]",
];

/// Returns the Bot CLI family metadata for `name`, if it is allowed in a Bot shell.
pub fn find_bot_cli_family(name: &str) -> Option<&'static BotCliFamily> {
    BOT_CLI_FAMILIES.iter().find(|family| family.name == name)
}

/// The token a run's shell uses to reach its Space.
const BOT_TOKEN_ENV: &str = "NEHA_BOT_TOKEN";
/// The Space address a run's shell uses.
const BOT_SPACE_ENV: &str = "NEHA_SPACE_URL";
/// The Chat a run works in.
const BOT_CHAT_ENV: &str = "NEHA_CHAT";
/// The public Host a Bot's shell sends when an internal origin is not the
/// authority the Space's request guard expects.
const BOT_HOST_ENV: &str = "NEHA_BOT_HOST";
/// The Bot's Workspace directory when its shell keeps the machine user's real
/// `HOME` (full access).
const BOT_WORKSPACE_ENV: &str = "NEHA_WORKING_DIR";
/// Legacy alias for [`BOT_WORKSPACE_ENV`].
const LEGACY_BOT_WORKSPACE_ENV: &str = "NEHA_WORKSPACE";

/// Connect timeout for Bot shell requests to the Space.
const BOT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Overall request timeout for Bot shell requests (bounded while allowing
/// large file transfers and 25 MiB audio transcriptions to complete).
const BOT_REQUEST_TIMEOUT: Duration = Duration::from_secs(300);

/// Builds the hardened HTTP client a Bot's shell uses for Space requests.
///
/// Bearer credentials are sent to the Space origin only: redirects are never
/// followed and environment proxies are bypassed.
fn build_bot_client(url: &str) -> Result<reqwest::Client> {
    super::config::resolve_localhost_subdomain(reqwest::Client::builder(), url)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(BOT_CONNECT_TIMEOUT)
        .timeout(BOT_REQUEST_TIMEOUT)
        .build()
        .context("cannot create the Bot's Space client")
}

/// The short-lived session a Bot's shell has instead of a User credential.
pub struct BotSession {
    url: String,
    token: String,
    chat: Option<Id>,
    /// The public Host an internal Space origin needs.
    host: Option<String>,
    /// The local bridge capability handed to this shell by its daemon.
    bridge: Option<BotBridge>,
    /// Bot credentials never travel through an environment proxy.
    client: reqwest::Client,
}

/// What a Bot's Page save wrote.
pub struct PageSaveResult {
    /// The Page.
    pub page: Id,
    /// The version it saved.
    pub version: u32,
    /// The Message that carries the Page Card, on the first save.
    pub message: Option<Id>,
}

impl BotSession {
    /// Reads the environment a Bot's run injects.
    pub fn from_env() -> Result<Self> {
        let token = std::env::var_os(BOT_TOKEN_ENV)
            .filter(|value| !value.is_empty())
            .context("this command runs in a Bot's shell and needs NEHA_BOT_TOKEN")?;
        let token = token
            .to_str()
            .context("NEHA_BOT_TOKEN is not valid UTF-8")?
            .to_owned();
        let url = std::env::var(BOT_SPACE_ENV)
            .context("NEHA_SPACE_URL is not set; a Bot's shell needs its Space address")?
            .trim_end_matches('/')
            .to_owned();
        let chat = match std::env::var(BOT_CHAT_ENV) {
            Ok(text) if !text.trim().is_empty() => Some(
                text.trim()
                    .parse()
                    .map_err(|error| anyhow::anyhow!("NEHA_CHAT is not a Chat id: {error}"))?,
            ),
            _ => None,
        };
        let host = std::env::var(BOT_HOST_ENV)
            .ok()
            .map(|host| host.trim().to_owned())
            .filter(|host| !host.is_empty());
        // The daemon injects the bridge origin and gate cookie only when this
        // Space is served through its local direct bridge. Both bind to the
        // exact bridge origin: a shell pointed at another Space URL receives
        // no cookie, and the bridge expects its own Host rather than the
        // deployment's public one.
        let bridge = BotBridge::from_env(&url);
        let host = if bridge.is_some() { None } else { host };
        let client = build_bot_client(&url)?;

        Ok(Self {
            url,
            token,
            chat,
            host,
            bridge,
            client,
        })
    }

    /// Returns the Chat to act in, which must be the token's Chat.
    fn chat(&self, requested: Option<Id>) -> Result<Id> {
        match (requested, self.chat) {
            (Some(chat), Some(bound)) if chat != bound => {
                bail!("this Bot's token is bound to Chat {bound}; it cannot act in another Chat")
            }
            (Some(chat), _) => Ok(chat),
            (None, Some(chat)) => Ok(chat),
            (None, None) => bail!("pass --chat; a Bot's shell does not name its Chat"),
        }
    }

    /// Builds one Bot request, naming the public Host when the deployment
    /// gives an internal origin.
    fn request(&self, method: reqwest::Method, url: String) -> reqwest::RequestBuilder {
        let bridge_cookie = self
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.cookie_for_url(&url));
        let mut request = self.client.request(method, url);
        if let Some(cookie) = bridge_cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        if let Some(host) = &self.host {
            request = request.header(reqwest::header::HOST, host);
        }
        request
    }

    /// Lists the readable Pages and Files in the token's Conversation or Board Library.
    pub async fn library_list(&self, json_output: bool) -> Result<()> {
        let response = accepted(
            self.request(
                reqwest::Method::GET,
                format!("{}{}", self.url, endpoints::BOT_LIBRARY),
            )
            .bearer_auth(&self.token)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        let value = response
            .json::<Value>()
            .await
            .context("the Space's answer does not describe a Library")?;
        if json_output {
            println!("{}", serde_json::to_string_pretty(&value)?);
            return Ok(());
        }
        for line in format_library_lines(&value) {
            println!("{line}");
        }
        Ok(())
    }

    /// Exports the Conversation bound to the token as Markdown, writing to
    /// stdout when `out` is absent or `-`, or creating parent directories and
    /// writing to `out`.
    pub async fn chat_export(&self, out: Option<&Path>) -> Result<()> {
        let response = accepted(
            self.request(
                reqwest::Method::GET,
                format!("{}{}", self.url, endpoints::BOT_EXPORT),
            )
            .bearer_auth(&self.token)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        let bytes = response
            .bytes()
            .await
            .context("the exported conversation could not be read")?;
        match out {
            None => {
                use std::io::Write as _;
                let mut stdout = std::io::stdout();
                stdout.write_all(&bytes)?;
                stdout.flush()?;
            }
            Some(path) if path == Path::new("-") => {
                use std::io::Write as _;
                let mut stdout = std::io::stdout();
                stdout.write_all(&bytes)?;
                stdout.flush()?;
            }
            Some(path) => {
                if let Some(parent) = path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent)
                        .with_context(|| format!("cannot create directory {}", parent.display()))?;
                }
                std::fs::write(path, &bytes)
                    .with_context(|| format!("cannot write {}", path.display()))?;
                println!("{}", path.display());
            }
        }
        Ok(())
    }

    /// Reads the Board or Group this Bot's shell is bound to.
    pub async fn board_read(&self, include_canvas: bool, json_output: bool) -> Result<()> {
        let value = self
            .get_json(
                endpoints::BOT_BOARD,
                &[("include_canvas", include_canvas.to_string())],
            )
            .await?;
        print_answer(&value, json_output, format_board_lines)
    }

    /// Lists the Tasks in the Container this Bot's shell is bound to.
    pub async fn task_list(&self, json_output: bool) -> Result<()> {
        let value = self.get_json(endpoints::BOT_TASKS, &[]).await?;
        print_answer(&value, json_output, format_task_list_lines)
    }

    /// Reads one Task and the tail of its Thread.
    pub async fn task_get(&self, task: Id, tail: usize, json_output: bool) -> Result<()> {
        let value = self
            .get_json(
                &endpoints::bot_tasks_by_task(task),
                &[("tail", tail.to_string())],
            )
            .await?;
        print_answer(&value, json_output, |value| format_task_lines(value, tail))
    }

    /// Lists the Threads in the Container this Bot's shell is bound to.
    pub async fn thread_list(
        &self,
        limit: usize,
        before_seq: Option<Seq>,
        json_output: bool,
    ) -> Result<()> {
        let mut query = vec![("limit", limit.to_string())];
        if let Some(seq) = before_seq {
            query.push(("before_seq", seq.to_string()));
        }
        let value = self.get_json(endpoints::BOT_THREADS, &query).await?;
        print_answer(&value, json_output, format_thread_list_lines)
    }

    /// Reads the tail of one Thread in the Container this Bot's shell is bound to.
    pub async fn thread_read(
        &self,
        thread: Id,
        tail: usize,
        before_seq: Option<Seq>,
        json_output: bool,
    ) -> Result<()> {
        let mut query = vec![("tail", tail.to_string())];
        if let Some(seq) = before_seq {
            query.push(("before_seq", seq.to_string()));
        }
        let value = self
            .get_json(&endpoints::bot_threads_by_thread(thread), &query)
            .await?;
        print_answer(&value, json_output, |value| {
            format_thread_lines(value, tail)
        })
    }

    /// Reads one JSON answer from the Bot's Space.
    async fn get_json(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        let response = accepted(
            self.request(reqwest::Method::GET, format!("{}{path}", self.url))
                .query(query)
                .bearer_auth(&self.token)
                .send()
                .await
                .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        response
            .json()
            .await
            .context("the Space's answer is not JSON")
    }

    /// Downloads one Page of the token's Conversation or Board Library into the Bot's directory.
    pub async fn page_get(&self, page: Id, out: Option<&Path>) -> Result<()> {
        let response = accepted(
            self.request(
                reqwest::Method::GET,
                format!("{}{}", self.url, endpoints::bot_pages_by_page(page)),
            )
            .bearer_auth(&self.token)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        let name = response
            .headers()
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|value| value.to_str().ok())
            .and_then(disposition_name)
            .or_else(|| Some(format!("{page}.html")));
        let workspace = match out {
            Some(_) => None,
            None => Some(default_download_dir()?),
        };
        write_response_stream(response, name.as_deref(), out, workspace).await
    }

    /// Downloads one File of the token's Chat and writes it into the Bot's
    /// directory, under the name the Space gives it.
    pub async fn file_get(&self, file: Id, out: Option<&Path>) -> Result<()> {
        let response = accepted(
            self.request(
                reqwest::Method::GET,
                format!("{}{}", self.url, endpoints::bot_files_by_id(file)),
            )
            .bearer_auth(&self.token)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        let name = response
            .headers()
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|value| value.to_str().ok())
            .and_then(disposition_name);
        let workspace = match out {
            Some(_) => None,
            None => Some(default_download_dir()?),
        };
        write_response_stream(response, name.as_deref(), out, workspace).await
    }

    /// Uploads one File into the token's Chat and sends it as the Bot.
    pub async fn chat_send(
        &self,
        path: &Path,
        requested: Option<Id>,
        text: Option<&str>,
    ) -> Result<()> {
        let chat = self.chat(requested)?;
        let uploaded = self.upload(path).await?;
        let mut body = serde_json::json!({"chat": chat, "text": text.unwrap_or_default()});
        body["file"] = serde_json::json!(uploaded.id);
        let response = accepted(
            self.request(
                reqwest::Method::POST,
                format!("{}{}", self.url, endpoints::BOT_MESSAGES),
            )
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        let value = response
            .json::<Value>()
            .await
            .context("the Space's answer does not describe a Message")?;
        let message: Id = value["message"]
            .as_str()
            .and_then(|text| text.parse().ok())
            .context("the Space's answer has no Message id")?;
        println!("Sent {message} in Chat {chat}.");
        println!("  file {} ({})", uploaded.id, uploaded.name);

        Ok(())
    }

    /// Uploads one File into the token's Chat without sending a Message, so a
    /// Card or another reference can name the File id instead of posting a
    /// second copy; prints what the Space recorded.
    pub async fn file_put(&self, path: &Path, json_output: bool) -> Result<()> {
        print_file_put(&self.upload(path).await?, json_output)
    }

    /// Transcribes one local audio file through the Space's configured voice
    /// transcription Model, optionally requesting segment timestamps.
    pub async fn audio_transcribe(
        &self,
        path: &Path,
        timestamps: bool,
        language: Option<&str>,
        model: Option<&str>,
        json_output: bool,
    ) -> Result<()> {
        const MAX_AUDIO_BYTES: u64 = 25 * 1024 * 1024;
        let media_type = audio_media_type(path).with_context(|| {
            format!(
                "unsupported audio format for {}; use mp3, wav, m4a, mp4, ogg, webm, or aac",
                path.display()
            )
        })?;
        let mut file =
            std::fs::File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
        let mut bytes = Vec::new();
        use std::io::Read as _;
        file.by_ref()
            .take(MAX_AUDIO_BYTES + 1)
            .read_to_end(&mut bytes)
            .with_context(|| format!("cannot read {}", path.display()))?;
        if bytes.is_empty() {
            bail!("{} is empty", path.display());
        }
        if bytes.len() as u64 > MAX_AUDIO_BYTES {
            bail!(
                "{} is over 25 MiB; audio transcription accepts at most 25 MiB per call—split long audio into shorter chunks (for example with ffmpeg) and transcribe each chunk",
                path.display()
            );
        }
        let mut query = vec![("details", "1".to_owned())];
        if timestamps {
            query.push(("timestamps", "1".to_owned()));
        }
        if let Some(language) = language.map(str::trim).filter(|s| !s.is_empty()) {
            query.push(("language", language.to_owned()));
        }
        if let Some(model_name) = model.map(str::trim).filter(|s| !s.is_empty()) {
            query.push(("model_name", model_name.to_owned()));
        }
        let response = accepted(
            self.request(
                reqwest::Method::POST,
                format!("{}{}", self.url, endpoints::BOT_AUDIO_TRANSCRIBE),
            )
            .query(&query)
            .header(reqwest::header::CONTENT_TYPE, media_type)
            .bearer_auth(&self.token)
            .body(bytes)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        let value = response
            .json::<Value>()
            .await
            .context("the Space's answer is not a transcription JSON object")?;
        if json_output {
            println!("{}", serde_json::to_string_pretty(&value)?);
            return Ok(());
        }
        let text = value["text"].as_str().unwrap_or_default();
        if timestamps {
            if let Some(segments) = value["segments"].as_array()
                && !segments.is_empty()
            {
                for segment in segments {
                    let start = segment["start_ms"].as_u64().unwrap_or(0);
                    let end = segment["end_ms"].as_u64().unwrap_or(start);
                    let body = segment["text"].as_str().unwrap_or_default();
                    println!(
                        "[{} - {}] {body}",
                        format_timestamp_ms(start),
                        format_timestamp_ms(end)
                    );
                }
                return Ok(());
            }
            if !text.is_empty() {
                let model_label = value["model"].as_str().unwrap_or("the selected model");
                eprintln!(
                    "note: {model_label} returned plain text without segment timestamps; printing full text"
                );
            }
        }
        if !text.is_empty() {
            println!("{text}");
        }
        Ok(())
    }

    /// Saves one Page version, creating the Page when `page` is absent.
    pub async fn page_save(
        &self,
        path: &Path,
        title: Option<&str>,
        page: Option<Id>,
    ) -> Result<PageSaveResult> {
        let bytes = read_page_for_upload(path)?;
        let command = Id::new();
        let url = page.map_or_else(
            || format!("{}{}", self.url, endpoints::BOT_PAGES),
            |page| format!("{}{}", self.url, endpoints::bot_pages_by_page(page)),
        );
        let mut request = self
            .request(reqwest::Method::POST, url)
            .query(&[("command", command.to_string())])
            .header(reqwest::header::CONTENT_TYPE, "text/html; charset=utf-8")
            .bearer_auth(&self.token)
            .body(bytes);
        if let Some(title) = title {
            request = request.query(&[("title", title)]);
        }
        let response = accepted(request.send().await.context(SPACE_UNREACHABLE)?).await?;
        let value = response
            .json::<Value>()
            .await
            .context("the Space's answer does not describe a Page")?;
        let page = value["page"]
            .as_str()
            .and_then(|page| page.parse().ok())
            .context("the Space's answer has no Page id")?;
        let version = value["version"]
            .as_u64()
            .and_then(|version| u32::try_from(version).ok())
            .context("the Space's answer has no Page version")?;
        let message = value["message"]
            .as_str()
            .and_then(|message| message.parse().ok());

        Ok(PageSaveResult {
            page,
            version,
            message,
        })
    }

    /// Uploads one File into the token's Chat and returns what the Space
    /// recorded, validated as the same `FileSummary` the full CLI reads.
    async fn upload(&self, path: &Path) -> Result<FileSummary> {
        let (body, len) = open_upload_body(path).await?;
        let name = path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .with_context(|| format!("{} has no usable file name", path.display()))?;
        let response = accepted(
            self.request(
                reqwest::Method::POST,
                format!("{}{}", self.url, endpoints::BOT_FILES),
            )
            .query(&[
                ("name", name),
                (
                    "media_type",
                    neha::file::media_type_for(&path.to_string_lossy()),
                ),
            ])
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .header(reqwest::header::CONTENT_LENGTH, len)
            .bearer_auth(&self.token)
            .body(body)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        response
            .json::<FileSummary>()
            .await
            .context("the Space's answer does not describe a File")
    }
}

/// Prints what `neha file put` uploaded: the one line a Bot reads the File id
/// from, or the File record as JSON.
///
/// Both Bot CLIs print through this one function, so `neha-app` and the
/// Worker's `neha` link stay byte-for-byte the same.
pub fn print_file_put(file: &FileSummary, json_output: bool) -> Result<()> {
    if json_output {
        println!("{}", serde_json::to_string_pretty(file)?);
    } else {
        println!("{}", file_put_line(file));
    }

    Ok(())
}

/// Maps a local audio file extension to the MIME type accepted by
/// `/api/bot/audio/transcribe`.
fn audio_media_type(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "mp3" => Some("audio/mpeg"),
        "wav" => Some("audio/wav"),
        "m4a" | "mp4" => Some("audio/mp4"),
        "ogg" | "oga" => Some("audio/ogg"),
        "webm" => Some("audio/webm"),
        "aac" => Some("audio/aac"),
        _ => None,
    }
}

/// Formats a millisecond offset as `MM:SS.cc` (or `HH:MM:SS.cc` from one hour).
fn format_timestamp_ms(ms: u64) -> String {
    let total_centis = ms / 10;
    let centis = total_centis % 100;
    let total_secs = total_centis / 100;
    let secs = total_secs % 60;
    let total_mins = total_secs / 60;
    let mins = total_mins % 60;
    let hours = total_mins / 60;
    if hours > 0 {
        format!("{hours:02}:{mins:02}:{secs:02}.{centis:02}")
    } else {
        format!("{mins:02}:{secs:02}.{centis:02}")
    }
}

/// Formats the one-line `neha file put` result.
///
/// The Space's File name and media type are untrusted text: escape them like
/// `library list` does so a constructed name cannot forge a line or inject a
/// terminal escape into the Bot's output.
fn file_put_line(file: &FileSummary) -> String {
    format!(
        "Uploaded {} ({}, {}, {} bytes)",
        file.id,
        escape_text(&file.name),
        escape_text(&file.media_type),
        file.size
    )
}

/// Formats the text lines for `library list`, escaping control characters so
/// untrusted titles or file names cannot forge extra lines or inject terminal
/// escape sequences.
fn format_library_lines(value: &Value) -> Vec<String> {
    let pages = value["pages"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let files = value["files"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if pages.is_empty() && files.is_empty() {
        return vec!["Library is empty.".to_owned()];
    }
    let mut lines = Vec::with_capacity(pages.len() + files.len());
    for page in pages {
        let id = escape_text(page["id"].as_str().unwrap_or("-"));
        let title = escape_text(page["title"].as_str().unwrap_or(""));
        let version = page["current_version"].as_u64().unwrap_or(1);
        lines.push(format!("page  {id}  v{version}  {title}"));
    }
    for file in files {
        let id = escape_text(file["id"].as_str().unwrap_or("-"));
        let name = escape_text(file["name"].as_str().unwrap_or(""));
        let media_type = escape_text(file["media_type"].as_str().unwrap_or(""));
        let size = file["size"].as_u64().unwrap_or(0);
        lines.push(format!("file  {id}  {size}B  {media_type}  {name}"));
    }
    lines
}

/// Prints one pull answer, as JSON or as readable lines.
fn print_answer(
    value: &Value,
    json_output: bool,
    lines: impl FnOnce(&Value) -> Vec<String>,
) -> Result<()> {
    if json_output {
        println!("{}", serde_json::to_string_pretty(value)?);
        return Ok(());
    }
    for line in lines(value) {
        println!("{line}");
    }
    Ok(())
}

/// Formats the text lines for `board read`.
fn format_board_lines(value: &Value) -> Vec<String> {
    let kind = match value["container"].as_str() {
        Some("group") => "Group",
        _ => "Board",
    };
    let mut lines = vec![format!(
        "{kind} {}  {}",
        escape_text(value["id"].as_str().unwrap_or("-")),
        escape_text(value["name"].as_str().unwrap_or(""))
    )];
    if let Some(description) = value["description"].as_str() {
        lines.push(format!("  description: {}", escape_text(description)));
    }
    lines.push(format!(
        "  owner: {}",
        escape_text(value["owner"].as_str().unwrap_or("-"))
    ));
    lines.push(format!(
        "  archived: {}",
        value["archived"].as_bool().unwrap_or(false)
    ));
    if let Some(canvas) = value.get("canvas").filter(|canvas| canvas.is_object()) {
        lines.push(format!(
            "  Canvas: revision {}",
            canvas["revision"].as_u64().unwrap_or(0)
        ));
    }
    for page in value["library"]["pages"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
    {
        lines.push(format!(
            "  page {}  v{}  {}",
            escape_text(page["id"].as_str().unwrap_or("-")),
            page["current_version"].as_u64().unwrap_or(1),
            escape_text(page["title"].as_str().unwrap_or(""))
        ));
    }
    for file in value["library"]["files"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
    {
        lines.push(format!(
            "  file {}  {}B  {}  {}",
            escape_text(file["id"].as_str().unwrap_or("-")),
            file["size"].as_u64().unwrap_or(0),
            escape_text(file["media_type"].as_str().unwrap_or("")),
            escape_text(file["name"].as_str().unwrap_or(""))
        ));
    }
    // The Canvas stays Markdown, so its line breaks and tabs survive; a
    // terminal control sequence still cannot reach the shell.
    if let Some(content) = value["canvas"]["content"].as_str()
        && !content.trim().is_empty()
    {
        lines.push(String::new());
        lines.push(canvas_text(content));
    }
    lines
}

/// Formats the text lines for `task list`.
fn format_task_list_lines(value: &Value) -> Vec<String> {
    let tasks = value["tasks"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if tasks.is_empty() {
        return vec!["No Tasks.".to_owned()];
    }
    let mut lines = Vec::with_capacity(tasks.len() + 1);
    for task in tasks {
        let mut line = format!(
            "{}  {}  owner {}",
            escape_text(task["task"].as_str().unwrap_or("-")),
            escape_text(task["state"].as_str().unwrap_or("-")),
            escape_text(task["owner"].as_str().unwrap_or("-"))
        );
        if let Some(assignee) = task["assignee"].as_str() {
            line.push_str(&format!("  assignee {assignee}"));
        }
        if let Some(tags) = task["tags"].as_array().filter(|tags| !tags.is_empty()) {
            let tags = tags
                .iter()
                .filter_map(Value::as_str)
                .map(escape_text)
                .collect::<Vec<_>>();
            line.push_str(&format!("  tags {}", tags.join(", ")));
        }
        if let Some(needs) = task["needs"].as_array().filter(|needs| !needs.is_empty()) {
            let needs = needs
                .iter()
                .filter_map(Value::as_str)
                .map(escape_text)
                .collect::<Vec<_>>();
            line.push_str(&format!("  needs {}", needs.join(", ")));
        }
        lines.push(line);
    }
    let total = value["total"].as_u64().unwrap_or(tasks.len() as u64);
    if total > tasks.len() as u64 {
        lines.push(format!("showing {} of {total} Tasks", tasks.len()));
    }
    lines
}

/// Formats the text lines for `task get`.
fn format_task_lines(value: &Value, tail: usize) -> Vec<String> {
    let task = &value["task"];
    let mut lines = vec![format!(
        "{}  {}",
        escape_text(task["task"].as_str().unwrap_or("-")),
        escape_text(task["state"].as_str().unwrap_or("-"))
    )];
    lines.push(format!(
        "  owner: {}",
        escape_text(task["owner"].as_str().unwrap_or("-"))
    ));
    lines.push(format!(
        "  thread: {}",
        escape_text(task["thread"].as_str().unwrap_or("-"))
    ));
    if let Some(assignee) = task["assignee"].as_str() {
        lines.push(format!("  assignee: {}", escape_text(assignee)));
    }
    if let Some(claimed_by) = task["claimed_by"].as_str() {
        lines.push(format!("  claimed by: {}", escape_text(claimed_by)));
    }
    let tags = task["tags"]
        .as_array()
        .map(|tags| {
            tags.iter()
                .filter_map(Value::as_str)
                .map(escape_text)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if !tags.is_empty() {
        lines.push(format!("  tags: {}", tags.join(", ")));
    }
    let needs = task["needs"]
        .as_array()
        .map(|needs| {
            needs
                .iter()
                .filter_map(Value::as_str)
                .map(escape_text)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if !needs.is_empty() {
        lines.push(format!("  needs: {}", needs.join(", ")));
    }
    lines.extend(format_message_lines(&value["messages"]));
    if let Some(notice) = truncation_notice(value, tail) {
        lines.push(notice.to_owned());
    }
    lines
}

/// Formats the text lines for `thread read`.
fn format_thread_lines(value: &Value, tail: usize) -> Vec<String> {
    let mut lines = format_message_lines(&value["messages"]);
    if let Some(notice) = truncation_notice(value, tail) {
        lines.push(notice.to_owned());
    }
    lines
}

/// Formats the text lines for `thread list`.
fn format_thread_list_lines(value: &Value) -> Vec<String> {
    let threads = value["threads"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if threads.is_empty() {
        return vec!["No Threads.".to_owned()];
    }
    let mut lines = Vec::with_capacity(threads.len() + 1);
    for thread in threads {
        let mut line = format!(
            "{}  {} replies  author {}",
            escape_text(thread["thread"].as_str().unwrap_or("-")),
            thread["reply_count"].as_u64().unwrap_or(0),
            escape_text(thread["author_name"].as_str().unwrap_or("-"))
        );
        if let Some(task) = thread["task"].as_str() {
            line.push_str(&format!("  task {task}"));
            if let Some(state) = thread["task_state"].as_str() {
                line.push_str(&format!(" ({state})"));
            }
            if let Some(title) = thread["task_title"].as_str() {
                line.push_str(&format!(" {}", escape_text(title)));
            }
        }
        line.push_str(&format!(
            "  {}",
            escape_text(thread["preview"].as_str().unwrap_or(""))
        ));
        lines.push(line);
    }
    if value["has_more"].as_bool() == Some(true) {
        if let Some(next) = value["next_before_seq"].as_i64() {
            lines.push(format!("more Threads available; pass --before-seq {next}"));
        } else {
            lines.push("more Threads available".to_owned());
        }
    }
    lines
}

/// The notice a text answer prints when a pull dropped part of a Thread.
///
/// The Space keeps the newest `tail` Messages before it applies the answer's
/// byte bound, so `truncated` with exactly `tail` Messages means older
/// Messages were left out by count, while fewer Messages mean the byte bound
/// cut the answer. The byte bound cannot be escaped by raising `--tail`, so
/// its notice offers `--before-seq` instead; a single oversized newest Message
/// is reported as an omitted-history case because the answer cannot tell the
/// two apart.
fn truncation_notice(value: &Value, tail: usize) -> Option<&'static str> {
    if value["truncated"].as_bool() != Some(true) {
        return None;
    }
    let kept = value["messages"].as_array().map_or(0, Vec::len);
    Some(if kept < tail {
        "(the answer hit its byte bound: some Messages were shortened or dropped; read an earlier stretch with `neha thread read --before-seq <seq>`)"
    } else if tail >= 100 {
        "(older Messages omitted; read them with `neha thread read --before-seq <seq>`)"
    } else {
        "(older Messages omitted; raise --tail, or read them with `neha thread read --before-seq <seq>`)"
    })
}

/// Formats Thread Messages as one line each, oldest first.
fn format_message_lines(messages: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    for message in messages.as_array().map(Vec::as_slice).unwrap_or(&[]) {
        let author = match message["author"]["kind"].as_str() {
            Some("bot") => "Bot",
            _ => "User",
        };
        let seq = escape_text(message["seq"].as_str().unwrap_or("-"));
        let text = escape_text(message["text"].as_str().unwrap_or(""));
        lines.push(if text.is_empty() {
            format!("[{seq}] {author}:")
        } else {
            format!("[{seq}] {author}: {text}")
        });
        if let Some(file) = message["file"].as_str() {
            lines.push(format!("  file {}", escape_text(file)));
        }
    }
    lines
}

/// Keeps a Canvas's Markdown line breaks while refusing terminal controls.
fn canvas_text(content: &str) -> String {
    use std::fmt::Write as _;

    let mut text = String::with_capacity(content.len());
    for ch in content.chars() {
        match ch {
            '\n' | '\t' => text.push(ch),
            ch if ch.is_control() => {
                let _ = write!(text, "\\u{{{:04x}}}", ch as u32);
            }
            ch => text.push(ch),
        }
    }
    text
}

/// Escapes control characters, Unicode line separators, and the escape
/// character so Space-supplied text renders on one safe line.
fn escape_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            '\u{2028}' => escaped.push_str("\\u{2028}"),
            '\u{2029}' => escaped.push_str("\\u{2029}"),
            ch if ch.is_control() => escaped.push_str(&format!("\\u{{{:04x}}}", ch as u32)),
            ch => escaped.push(ch),
        }
    }

    escaped
}

/// Rejects a Space answer that is not a success, with its scrubbed refusal.
async fn accepted(response: reqwest::Response) -> Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body: Value = response.json().await.unwrap_or(Value::Null);
    // The Space chooses these strings, and the CLI prints the error; a
    // control character must not reach the terminal.
    let code = neha::diagnostics::scrub_error(body["code"].as_str().unwrap_or("error"));
    let message = neha::diagnostics::scrub_error(
        body["message"]
            .as_str()
            .or(status.canonical_reason())
            .unwrap_or("no message"),
    );
    bail!("the Space refused ({code}): {message}");
}

/// Opens a File for streamed upload with its declared length, refusing one
/// larger than the Space holds without buffering its bytes in memory.
///
/// The path is checked before opening so a FIFO cannot wait for a writer; the
/// opened handle decides the type and length. The stream reads 64 KiB chunks
/// capped at the declared `len` (`<= MAX_FILE_BYTES`) so `Content-Length`
/// always matches the streamed body and a concurrently growing file never
/// sends unbounded bytes.
pub async fn open_upload_body(path: &Path) -> Result<(reqwest::Body, u64)> {
    use tokio::io::AsyncReadExt as _;

    if !tokio::fs::metadata(path)
        .await
        .with_context(|| format!("cannot read {}", path.display()))?
        .is_file()
    {
        bail!("{} is not a file", path.display());
    }
    let file = tokio::fs::File::open(path)
        .await
        .with_context(|| format!("cannot read {}", path.display()))?;
    let metadata = file
        .metadata()
        .await
        .with_context(|| format!("cannot read {}", path.display()))?;
    if !metadata.is_file() {
        bail!("{} is not a file", path.display());
    }
    let len = metadata.len();
    if len > neha::file::MAX_FILE_BYTES {
        bail!(
            "{} is {len} bytes; a File can be at most {} bytes",
            path.display(),
            neha::file::MAX_FILE_BYTES
        );
    }
    let limited = file.take(len);
    let stream = futures_util::stream::try_unfold(limited, |mut reader| async move {
        let mut chunk = vec![0u8; 64 * 1024];
        let read = reader.read(&mut chunk).await?;
        if read == 0 {
            return Ok::<_, std::io::Error>(None);
        }
        chunk.truncate(read);
        Ok(Some((chunk, reader)))
    });
    Ok((reqwest::Body::wrap_stream(stream), len))
}

/// Reads a Page HTML file for upload, refusing anything larger than
/// [`neha::record::MAX_PAGE_BYTES`] before buffering it into memory.
fn read_page_for_upload(path: &Path) -> Result<Vec<u8>> {
    let metadata = fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    if !metadata.is_file() {
        bail!("{} is not a file", path.display());
    }
    if metadata.len() > neha::record::MAX_PAGE_BYTES {
        bail!("a Page must be at most 2 MiB");
    }
    let bytes = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    if bytes.len() as u64 > neha::record::MAX_PAGE_BYTES {
        bail!("a Page must be at most 2 MiB");
    }
    Ok(bytes)
}

/// Returns the default directory for `file get` and `page get` when `--out` is
/// omitted: `NEHA_WORKING_DIR` (or legacy `NEHA_WORKSPACE`) when set to an
/// existing directory, otherwise `HOME`.
fn default_download_dir() -> Result<std::path::PathBuf> {
    default_download_dir_from_lookup(|name| std::env::var_os(name))
}

fn default_download_dir_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<std::path::PathBuf> {
    let workspace = lookup(BOT_WORKSPACE_ENV)
        .filter(|value| !value.is_empty())
        .or_else(|| lookup(LEGACY_BOT_WORKSPACE_ENV).filter(|value| !value.is_empty()));
    default_download_dir_from(workspace, lookup("HOME"))
}

fn default_download_dir_from(
    workspace: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Result<std::path::PathBuf> {
    workspace
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_dir())
        .or_else(|| {
            home.filter(|value| !value.is_empty())
                .map(std::path::PathBuf::from)
                .filter(|path| path.is_dir())
        })
        .context("a Bot's shell has no NEHA_WORKING_DIR or HOME folder")
}

/// Streams a response body into `writer`, returning the number of bytes written.
async fn copy_response_stream<W: tokio::io::AsyncWrite + Unpin>(
    mut response: reqwest::Response,
    writer: &mut W,
    write_context: impl Fn() -> String,
) -> Result<u64> {
    use tokio::io::AsyncWriteExt as _;

    let mut written: u64 = 0;
    while let Some(chunk) = response
        .chunk()
        .await
        .context("the Space's answer was cut short")?
    {
        writer
            .write_all(&chunk)
            .await
            .with_context(&write_context)?;
        written += chunk.len() as u64;
    }
    writer.flush().await.with_context(&write_context)?;
    Ok(written)
}

/// Streams one downloaded HTTP response directly to stdout (`-`) or disk
/// without buffering the full body in memory.
///
/// An explicit ordinary destination is staged beside it and replaced only
/// after the stream completes; an implicit destination is never overwritten.
pub async fn write_response_stream(
    response: reqwest::Response,
    name: Option<&str>,
    out: Option<&Path>,
    implicit_dir: Option<std::path::PathBuf>,
) -> Result<()> {
    if out == Some(Path::new("-")) {
        let mut stdout = tokio::io::stdout();
        copy_response_stream(response, &mut stdout, || {
            "cannot write to stdout".to_owned()
        })
        .await?;
        return Ok(());
    }
    let path = match out {
        Some(path) if !path.is_dir() => path.to_path_buf(),
        Some(directory) => directory.join(space_file_name(name)?),
        None => {
            let name = space_file_name(name)?;
            match implicit_dir {
                Some(directory) => directory.join(name),
                None => std::path::PathBuf::from(name),
            }
        }
    };
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent {
        tokio::fs::create_dir_all(parent)
            .await
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    let (mut file, staged) = if out.is_none() {
        match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
        {
            Ok(file) => (file, None),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                bail!(
                    "{} already exists; pass --out with the path you want",
                    path.display()
                );
            }
            Err(error) => {
                return Err(error).with_context(|| format!("cannot write {}", path.display()));
            }
        }
    } else {
        // Stage an explicit ordinary destination beside it and replace it only
        // after the download finishes. Special files (devices, FIFOs, and
        // symlinks) keep their direct write.
        let existing = match tokio::fs::symlink_metadata(&path).await {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(error).with_context(|| format!("cannot inspect {}", path.display()));
            }
        };
        if existing.as_ref().is_none_or(|metadata| metadata.is_file()) {
            let mut builder = tempfile::Builder::new();
            builder.prefix(".neha-download-");
            // A fresh download follows File::create's umask. An existing one
            // keeps its access bits, including +x, but not setuid/setgid.
            #[cfg(unix)]
            if existing.is_none() {
                use std::os::unix::fs::PermissionsExt as _;
                builder.permissions(fs::Permissions::from_mode(0o666));
            }
            let (file, temporary) = builder
                .tempfile_in(parent.unwrap_or(Path::new(".")))
                .with_context(|| {
                    format!("cannot create a temporary file beside {}", path.display())
                })?
                .into_parts();
            #[cfg(unix)]
            if let Some(metadata) = existing {
                use std::os::unix::fs::PermissionsExt as _;
                file.set_permissions(fs::Permissions::from_mode(
                    metadata.permissions().mode() & 0o777,
                ))?;
            }
            (tokio::fs::File::from_std(file), Some(temporary))
        } else {
            let file = tokio::fs::File::create(&path)
                .await
                .with_context(|| format!("cannot write {}", path.display()))?;
            (file, None)
        }
    };
    let result = copy_response_stream(response, &mut file, || {
        format!("cannot write {}", path.display())
    })
    .await;
    drop(file);
    let written = match result {
        Ok(written) => written,
        Err(error) => {
            if out.is_none() {
                let _ = tokio::fs::remove_file(&path).await;
            }
            return Err(error);
        }
    };
    if let Some(temporary) = staged {
        temporary
            .persist(&path)
            .with_context(|| format!("cannot move the download to {}", path.display()))?;
    }
    let shown = std::fs::canonicalize(&path).unwrap_or(path);
    println!("Wrote {} ({written} bytes).", shown.display());

    Ok(())
}

/// Reads the name the Space gave a File, as one path component.
///
/// Only an implicit destination, or a `--out` directory, needs this name.
fn space_file_name(name: Option<&str>) -> Result<String> {
    let Some(name) = name else {
        bail!("the Space did not name the File; pass --out with the path you want");
    };
    if !is_one_component(name) {
        bail!(
            "the Space named the File {name:?}, which is not a file name; pass --out with the path you want"
        );
    }

    Ok(name.to_owned())
}

/// Whether a name can be one path component, wherever this CLI runs.
fn is_one_component(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0'])
}

/// Reads the File name out of a `filename*=UTF-8''…` disposition parameter.
fn disposition_name(disposition: &str) -> Option<String> {
    let parameter = disposition.split(';').find(|part| {
        part.trim_start()
            .get(..9)
            .is_some_and(|name| name.eq_ignore_ascii_case("filename*"))
    })?;
    let encoded = parameter.split_once('=')?.1.trim();
    let (_charset, encoded) = encoded.split_once('\'')?;
    let (_language, encoded) = encoded.split_once('\'')?;
    percent_decode(encoded)
}

/// Decodes RFC 3986 percent-escapes into UTF-8 text.
fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            let digits = bytes.get(index + 1..index + 3)?;
            let high = (digits[0] as char).to_digit(16)?;
            let low = (digits[1] as char).to_digit(16)?;
            decoded.push(u8::try_from(high * 16 + low).ok()?);
            index += 3;
        } else {
            decoded.push(byte);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        default_download_dir_from, disposition_name, file_put_line, format_library_lines,
        format_task_lines, format_thread_lines, format_thread_list_lines, is_one_component,
        space_file_name, truncation_notice,
    };

    /// One Message in the shape a pull endpoint returns.
    fn message(index: usize) -> serde_json::Value {
        json!({
            "id": "0190a5d0-0000-7000-8000-000000000001",
            "chat": "0190a5d0-0000-7000-8000-000000000002",
            "author": {"kind": "user", "id": "0190a5d0-0000-7000-8000-000000000003"},
            "acting": null,
            "text": format!("m{index}"),
            "file": null,
            "at": "2026-01-01T00:00:00Z",
            "seq": (index + 1).to_string(),
            "run": null,
            "runs": [],
            "mentions": [],
            "all_bots": false,
        })
    }

    #[test]
    fn a_file_put_line_escapes_an_untrusted_name() {
        let file = neha::surface::FileSummary {
            id: neha::id::Id::new(),
            chat: neha::id::Id::new(),
            name: "shot\n\u{1b}[31m.png".to_owned(),
            media_type: "IMAGE/PNG; charset=binary".to_owned(),
            size: 9,
            sha256: "a".repeat(64),
            author: neha::record::Author::User(neha::id::Id::new()),
            acting: None,
            at: neha::time::Timestamp::UNIX_EPOCH,
            seq: neha::seq::Seq::from_i64(1).unwrap(),
        };
        let line = file_put_line(&file);
        assert_eq!(line.lines().count(), 1, "{line}");
        assert!(line.contains("shot\\n\\u{001b}[31m.png"), "{line}");
        assert!(line.contains("IMAGE/PNG; charset=binary"), "{line}");
    }

    #[test]
    fn a_pull_notice_names_whether_old_history_or_the_byte_bound_was_cut() {
        // A count-truncated answer still holds exactly the requested tail, and
        // raising --tail is the ordinary way to ask for the older Messages.
        let count = json!({
            "truncated": true,
            "messages": (0..3).map(message).collect::<Vec<_>>(),
        });
        let notice = truncation_notice(&count, 3).expect("a count notice");
        assert!(notice.contains("older Messages omitted"), "{notice}");
        assert!(notice.contains("raise --tail"), "{notice}");
        assert!(notice.contains("--before-seq"), "{notice}");

        // A byte-capped answer holds fewer Messages; raising --tail cannot get
        // past the bound, so the notice must not suggest it.
        let byte = json!({
            "truncated": true,
            "messages": (0..2).map(message).collect::<Vec<_>>(),
        });
        let notice = truncation_notice(&byte, 5).expect("a byte notice");
        assert!(notice.contains("byte bound"), "{notice}");
        assert!(!notice.contains("raise --tail"), "{notice}");
        assert!(notice.contains("--before-seq"), "{notice}");

        // At the maximum tail, do not suggest raising a value already at max.
        let capped = json!({
            "truncated": true,
            "messages": (0..100).map(message).collect::<Vec<_>>(),
        });
        let notice = truncation_notice(&capped, 100).expect("a capped count notice");
        assert!(notice.contains("--before-seq"), "{notice}");
        assert!(!notice.contains("raise --tail"), "{notice}");

        assert_eq!(
            truncation_notice(&json!({"truncated": false, "messages": []}), 20),
            None
        );
    }

    #[test]
    fn a_thread_read_prints_the_notice_after_its_messages() {
        let answer = json!({
            "thread": "0190a5d0-0000-7000-8000-000000000005",
            "truncated": true,
            "messages": (0..3).map(message).collect::<Vec<_>>(),
        });
        let lines = format_thread_lines(&answer, 3);
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert_eq!(lines[0], "[1] User: m0");
        assert!(lines[3].contains("older Messages omitted"), "{lines:?}");

        let task = json!({"task": {}, "truncated": true, "messages": []});
        let lines = format_task_lines(&task, 20);
        assert!(lines.last().unwrap().contains("byte bound"), "{lines:?}");
    }

    #[test]
    fn a_thread_list_formats_task_titles_and_escapes_untrusted_text() {
        let answer = json!({
            "threads": [
                {
                    "thread": "0190a5d0-0000-7000-8000-000000000005",
                    "preview": "hello\n\u{1b}[31mworld",
                    "reply_count": 2,
                    "last_activity": "2026-01-01T00:00:00Z",
                    "last_activity_seq": "4",
                    "author_kind": "user",
                    "author_name": "Ada",
                    "created": "2026-01-01T00:00:00Z",
                    "task": "0190a5d0-0000-7000-8000-000000000006",
                    "task_state": "ready",
                    "task_title": "Ship release",
                }
            ],
            "has_more": true,
            "next_before_seq": 4,
        });
        let lines = format_thread_list_lines(&answer);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].contains("2 replies"), "{lines:?}");
        assert!(
            lines[0].contains("task 0190a5d0-0000-7000-8000-000000000006"),
            "{lines:?}"
        );
        assert!(lines[0].contains("(ready)"), "{lines:?}");
        assert!(lines[0].contains("Ship release"), "{lines:?}");
        assert!(lines[0].contains("hello\\n\\u{001b}[31mworld"), "{lines:?}");
        assert!(lines[1].contains("--before-seq 4"), "{lines:?}");
        assert_eq!(
            format_thread_list_lines(&json!({"threads": [], "has_more": false})),
            vec!["No Threads.".to_owned()]
        );
    }

    #[test]
    fn default_download_dir_prefers_neha_workspace_over_home() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        let home = dir.path().join("home");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::create_dir(&home).unwrap();

        assert_eq!(
            default_download_dir_from(
                Some(workspace.as_os_str().to_owned()),
                Some(home.as_os_str().to_owned()),
            )
            .unwrap(),
            workspace
        );
        assert_eq!(
            default_download_dir_from(
                Some(std::ffi::OsString::new()),
                Some(home.as_os_str().to_owned()),
            )
            .unwrap(),
            home
        );
        assert_eq!(
            default_download_dir_from(None, Some(home.as_os_str().to_owned())).unwrap(),
            home
        );
        assert!(default_download_dir_from(None, None).is_err());

        // Legacy `NEHA_WORKSPACE` is honored when `NEHA_WORKING_DIR` is unset.
        let legacy = super::default_download_dir_from_lookup(|name| match name {
            "NEHA_WORKSPACE" => Some(workspace.as_os_str().to_owned()),
            "HOME" => Some(home.as_os_str().to_owned()),
            _ => None,
        })
        .unwrap();
        assert_eq!(legacy, workspace);
    }

    #[test]
    fn library_list_text_escapes_control_characters_and_newlines() {
        let payload = json!({
            "pages": [{
                "id": "p-1",
                "title": "Design\npage forged v1 Fake\r\x1b[31mRed",
                "current_version": 2,
            }],
            "files": [{
                "id": "f-1",
                "name": "notes\nfile forged\t\x1b]0;title\x07.txt",
                "media_type": "text/plain",
                "size": 12,
            }],
        });
        let lines = format_library_lines(&payload);
        assert_eq!(lines.len(), 2, "must not forge extra lines: {lines:?}");
        for line in &lines {
            assert!(
                !line.chars().any(|ch| ch.is_control()),
                "raw control character leaked: {line:?}"
            );
        }
        assert_eq!(
            lines[0],
            r"page  p-1  v2  Design\npage forged v1 Fake\r\u{001b}[31mRed"
        );
        assert_eq!(
            lines[1],
            r"file  f-1  12B  text/plain  notes\nfile forged\t\u{001b}]0;title\u{0007}.txt"
        );
        assert_eq!(
            format_library_lines(&json!({"pages": [], "files": []})),
            vec!["Library is empty."]
        );
    }

    #[test]
    fn a_space_file_name_is_one_component_or_the_caller_names_a_path() {
        assert_eq!(space_file_name(Some("notes.md")).unwrap(), "notes.md");
        assert!(space_file_name(None).is_err());
        assert!(space_file_name(Some("../secret")).is_err());
        assert!(space_file_name(Some("a/b")).is_err());
        for name in ["", ".", "..", "a\\b", "a\0b"] {
            assert!(!is_one_component(name), "{name:?}");
        }
    }

    #[test]
    fn a_disposition_name_decodes_utf8_percent_escapes() {
        assert_eq!(
            disposition_name("attachment; filename*=UTF-8''r%C3%A9sum%C3%A9.md").as_deref(),
            Some("résumé.md")
        );
        assert_eq!(disposition_name("attachment"), None);
    }

    /// Serves one raw HTTP response over loopback TCP so streaming download
    /// tests can exercise multi-chunk bodies and truncated connections.
    async fn serve_raw_http(payload: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut request = Vec::new();
            let mut buf = [0_u8; 512];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let Ok(read) = socket.read(&mut buf).await else {
                    break;
                };
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..read]);
            }
            let _ = socket.write_all(&payload).await;
            let _ = socket.shutdown().await;
        });
        (format!("http://{addr}/file"), task)
    }

    #[tokio::test]
    async fn write_response_stream_streams_to_file_stdout_and_cleans_up_on_truncation() {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt as _;
        use std::path::Path;

        let dir = tempfile::tempdir().unwrap();
        let body = b"streamed-file-contents";
        let ok_response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            std::str::from_utf8(body).unwrap()
        )
        .into_bytes();

        // 1. Implicit filename in target directory writes exact bytes and refuses
        //    to overwrite when called again without --out.
        let (url, task) = serve_raw_http(ok_response.clone()).await;
        let response = reqwest::get(&url).await.unwrap();
        super::write_response_stream(
            response,
            Some("report.txt"),
            None,
            Some(dir.path().to_path_buf()),
        )
        .await
        .unwrap();
        task.await.unwrap();
        let dest = dir.path().join("report.txt");
        assert_eq!(std::fs::read(&dest).unwrap(), body);

        let (url, task) = serve_raw_http(ok_response.clone()).await;
        let response = reqwest::get(&url).await.unwrap();
        let exists_err = super::write_response_stream(
            response,
            Some("report.txt"),
            None,
            Some(dir.path().to_path_buf()),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(exists_err.contains("already exists"), "{exists_err}");
        task.abort();

        // 2. `-` streams to stdout without creating a `-` file.
        let (url, task) = serve_raw_http(ok_response.clone()).await;
        let response = reqwest::get(&url).await.unwrap();
        super::write_response_stream(response, Some("report.txt"), Some(Path::new("-")), None)
            .await
            .unwrap();
        task.await.unwrap();
        assert!(!dir.path().join("-").exists());

        // 3. Truncated stream returns an error and unlinks the newly created partial file.
        let truncated =
            b"HTTP/1.1 200 OK\r\nContent-Length: 1024\r\nConnection: close\r\n\r\npartial".to_vec();
        let partial_path = dir.path().join("partial.bin");
        let (url, task) = serve_raw_http(truncated.clone()).await;
        let response = reqwest::get(&url).await.unwrap();
        let err =
            super::write_response_stream(response, Some("partial.bin"), Some(&partial_path), None)
                .await
                .unwrap_err()
                .to_string();
        assert!(err.contains("cut short"), "{err}");
        task.await.unwrap();
        assert!(
            !partial_path.exists(),
            "a truncated download must remove the partial destination file"
        );

        // 4. An explicit destination keeps its bytes on a broken stream and is
        //    replaced only by a complete one; a symlink still writes through to
        //    its target.
        std::fs::write(&dest, b"old").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o775)).unwrap();
        let (url, task) = serve_raw_http(truncated).await;
        let response = reqwest::get(&url).await.unwrap();
        super::write_response_stream(response, Some("report.txt"), Some(&dest), None)
            .await
            .unwrap_err();
        task.await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"old");
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "the broken download must leave the old file and no temporary file"
        );

        let (url, task) = serve_raw_http(ok_response.clone()).await;
        let response = reqwest::get(&url).await.unwrap();
        super::write_response_stream(response, Some("report.txt"), Some(&dest), None)
            .await
            .unwrap();
        task.await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);

        #[cfg(unix)]
        {
            assert_eq!(
                std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
                0o775
            );
            let target = dir.path().join("target.txt");
            std::fs::write(&target, b"old").unwrap();
            let link = dir.path().join("link.txt");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            let (url, task) = serve_raw_http(ok_response).await;
            let response = reqwest::get(&url).await.unwrap();
            super::write_response_stream(response, Some("link.txt"), Some(&link), None)
                .await
                .unwrap();
            task.await.unwrap();
            assert!(
                std::fs::symlink_metadata(&link)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            assert_eq!(std::fs::read(&target).unwrap(), body);
        }
    }

    #[tokio::test]
    async fn bot_client_refuses_redirects_without_forwarding_bearer_token() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use tokio::io::AsyncWriteExt as _;

        // Target server that must never be contacted via redirect.
        let target_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_addr = target_listener.local_addr().unwrap();
        let target_hit = Arc::new(AtomicBool::new(false));
        let target_hit_clone = Arc::clone(&target_hit);
        let target_task = tokio::spawn(async move {
            if let Ok((mut stream, _)) = target_listener.accept().await {
                target_hit_clone.store(true, Ordering::SeqCst);
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    )
                    .await;
            }
        });

        let redirect_response = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://{target_addr}/steal\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let (url, redirect_task) = serve_raw_http(redirect_response.into_bytes()).await;

        let client = super::build_bot_client(&url).unwrap();
        let response = client
            .get(format!("{url}{}", super::endpoints::BOT_LIBRARY))
            .bearer_auth("secret-bot-run-token")
            .send()
            .await
            .unwrap();
        assert!(
            response.status().is_redirection(),
            "client must return the 3xx response instead of following it"
        );
        let err = super::accepted(response).await.unwrap_err().to_string();
        assert!(err.contains("the Space refused"), "{err}");

        redirect_task.await.unwrap();
        target_task.abort();
        assert!(
            !target_hit.load(Ordering::SeqCst),
            "redirect target must never receive the bearer-authenticated request"
        );
    }
}
