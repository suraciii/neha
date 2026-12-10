//! The three Bot CLI commands a Hosted Worker's shell runs.
//!
//! A Bot's shell has no sign-in: it carries a short-lived run token and the
//! Space address in `NEHA_BOT_TOKEN` and `NEHA_SPACE_URL`, and acts only
//! through the `/api/bot/*` endpoints. The multicall `neha-worker` binary
//! exposes exactly the commands the system prompt names — `file get`,
//! `chat send --file`, and `page save` — so a Worker image can leave the whole
//! Space, database, and HTTP server stack out.
//!
//! The contracts are the same as `neha-app`'s Bot session: the same endpoints,
//! the same bounds, and the same refusal messages. `specs/cli/product.md` owns
//! the command surface.

use std::fs;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use neha::id::Id;
use serde_json::Value;

use super::SPACE_UNREACHABLE;

/// The token a run's shell uses to reach its Space.
const BOT_TOKEN_ENV: &str = "NEHA_BOT_TOKEN";
/// The Space address a run's shell uses.
const BOT_SPACE_ENV: &str = "NEHA_SPACE_URL";
/// The Chat a run works in.
const BOT_CHAT_ENV: &str = "NEHA_CHAT";
/// The public Host a Bot's shell sends when an internal origin is not the
/// authority the Space's request guard expects.
const BOT_HOST_ENV: &str = "NEHA_BOT_HOST";

/// The short-lived session a Bot's shell has instead of a User credential.
pub struct BotSession {
    url: String,
    token: String,
    chat: Option<Id>,
    /// The public Host an internal Space origin needs.
    host: Option<String>,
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
        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .context("cannot create the Bot's Space client")?;

        Ok(Self {
            url,
            token,
            chat,
            host,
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
        let mut request = self.client.request(method, url);
        if let Some(host) = &self.host {
            request = request.header(reqwest::header::HOST, host);
        }
        request
    }

    /// Downloads one File of the token's Chat and writes it into the Bot's
    /// directory, under the name the Space gives it.
    pub async fn file_get(&self, file: Id, out: Option<&Path>) -> Result<()> {
        let response = accepted(
            self.request(
                reqwest::Method::GET,
                format!("{}/api/bot/files/{file}", self.url),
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
        let bytes = response
            .bytes()
            .await
            .context("the Space's answer was cut short")?
            .to_vec();
        let workspace = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_dir())
            .context("a Bot's shell has no HOME folder")?;
        let written = write_downloaded(name.as_deref(), bytes, out, Some(workspace))?;
        let shown = written
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .or(name.as_deref())
            .unwrap_or("File");
        println!("  file {file} ({shown})");

        Ok(())
    }

    /// Uploads one File into the token's Chat and sends it as the Bot.
    pub async fn chat_send(
        &self,
        path: &Path,
        requested: Option<Id>,
        text: Option<&str>,
    ) -> Result<()> {
        let chat = self.chat(requested)?;
        let (uploaded, name) = self.upload(path).await?;
        let mut body = serde_json::json!({"chat": chat, "text": text.unwrap_or_default()});
        body["file"] = serde_json::json!(uploaded);
        let response = accepted(
            self.request(
                reqwest::Method::POST,
                format!("{}/api/bot/messages", self.url),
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
        println!("  file {uploaded} ({name})");

        Ok(())
    }

    /// Saves one Page version, creating the Page when `page` is absent.
    pub async fn page_save(
        &self,
        path: &Path,
        title: Option<&str>,
        page: Option<Id>,
    ) -> Result<PageSaveResult> {
        let bytes = read_for_upload(path)?;
        if bytes.len() as u64 > neha::record::MAX_PAGE_BYTES {
            bail!("a Page must be at most 2 MiB");
        }
        let command = Id::new();
        let url = page.map_or_else(
            || format!("{}/api/bot/pages", self.url),
            |page| format!("{}/api/bot/pages/{page}", self.url),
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

    /// Uploads one File into the token's Chat and returns its id and name.
    async fn upload(&self, path: &Path) -> Result<(Id, String)> {
        let bytes = read_for_upload(path)?;
        let name = path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .with_context(|| format!("{} has no usable file name", path.display()))?;
        let response = accepted(
            self.request(reqwest::Method::POST, format!("{}/api/bot/files", self.url))
                .query(&[
                    ("name", name),
                    (
                        "media_type",
                        neha::file::media_type_for(&path.to_string_lossy()),
                    ),
                ])
                .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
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
            .context("the Space's answer does not describe a File")?;
        let id = value["id"]
            .as_str()
            .and_then(|id| id.parse().ok())
            .context("the Space's answer has no File id")?;

        Ok((id, name.to_owned()))
    }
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

/// Reads a File for upload, refusing one larger than the Space holds.
fn read_for_upload(path: &Path) -> Result<Vec<u8>> {
    let metadata = fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    if !metadata.is_file() {
        bail!("{} is not a file", path.display());
    }
    if metadata.len() > neha::file::MAX_FILE_BYTES {
        bail!(
            "{} is {} bytes; a File can be at most {} bytes",
            path.display(),
            metadata.len(),
            neha::file::MAX_FILE_BYTES
        );
    }
    fs::read(path).with_context(|| format!("cannot read {}", path.display()))
}

/// Writes one downloaded File to the destination a `file get` named.
fn write_downloaded(
    name: Option<&str>,
    bytes: Vec<u8>,
    out: Option<&Path>,
    implicit_dir: Option<std::path::PathBuf>,
) -> Result<std::path::PathBuf> {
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
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    if out.is_none() && path.exists() {
        bail!(
            "{} already exists; pass --out with the path you want",
            path.display()
        );
    }
    std::fs::write(&path, &bytes).with_context(|| format!("cannot write {}", path.display()))?;
    let shown = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    println!("Wrote {} ({} bytes).", shown.display(), bytes.len());

    Ok(path)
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
    use super::{disposition_name, is_one_component, space_file_name};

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
}
