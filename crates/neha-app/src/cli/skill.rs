//! The `neha skill` command family.

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::record::SkillLibrary;
use neha::surface::{CommandCall, SkillAdd, SkillAddScript, SkillUpdate};
use neha_space::commands::responses::{
    Skill, SkillAddResult, SkillDetail, SkillRemoveResult, SkillUpdateSummary,
};

use super::escape_text;
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum SkillCommand {
    /// Add a skill from a directory that holds a SKILL.md and its scripts.
    Add {
        /// The skill's directory: SKILL.md, and scripts directly in scripts/.
        path: std::path::PathBuf,
        /// The Bot whose library holds it; without it the Space's library
        /// holds it, which only the Admin may add to.
        #[arg(long)]
        bot: Option<Id>,
    },
    /// List skills: the Space's and your Bots', or one Bot's enabled skills.
    List {
        /// Only the skills this Bot may use.
        #[arg(long)]
        bot: Option<Id>,
    },
    /// Show one skill's document and scripts, or read one script by name.
    Show {
        /// The skill identifier.
        skill: Id,
        /// Read one exact script by file name instead of the skill summary.
        #[arg(long)]
        script: Option<String>,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Update a custom skill's description, body, or scripts.
    #[command(group(
        clap::ArgGroup::new("skill_update_fields")
            .args(["description", "body", "scripts_dir", "clear_scripts"])
            .required(true)
            .multiple(true)
    ))]
    Update {
        /// The custom skill identifier.
        skill: Id,
        /// Replace the skill's description.
        #[arg(long)]
        description: Option<String>,
        /// Replace the skill's body (without frontmatter).
        #[arg(long)]
        body: Option<String>,
        /// Replace the skill's scripts with the regular files directly in DIR.
        #[arg(long, value_name = "DIR", conflicts_with = "clear_scripts")]
        scripts_dir: Option<std::path::PathBuf>,
        /// Remove every script from the skill.
        #[arg(long, conflicts_with = "scripts_dir")]
        clear_scripts: bool,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Remove a skill from its library.
    Remove {
        /// The skill identifier.
        skill: Id,
    },
}

/// Adds, lists, and removes skills.
pub(super) async fn run(command: SkillCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        SkillCommand::Add { path, bot } => {
            let (document, scripts) = read_skill_directory(&path)?;
            let library = if bot.is_some() {
                SkillLibrary::Bot
            } else {
                SkillLibrary::Space
            };
            let result: SkillAddResult = client::command_typed(
                &credential,
                CommandCall::SkillAdd(SkillAdd {
                    library,
                    bot,
                    document,
                    scripts,
                }),
            )
            .await?;
            println!(
                "Added skill {} ({}) with {} script(s).",
                result.skill,
                result.name,
                result.scripts.len()
            );
            if let Some(bot) = bot {
                println!(
                    "Give it to the Bot with: neha bot skill enable {} {}",
                    bot, result.skill
                );
            }
        }
        SkillCommand::List { bot } => {
            let list: Vec<Skill> =
                client::command_typed(&credential, CommandCall::SkillList { bot }).await?;
            for row in skill_rows(&list) {
                println!("{row}");
            }
        }
        SkillCommand::Show {
            skill,
            script,
            json,
        } => {
            let detail: SkillDetail = client::command_typed(
                &credential,
                CommandCall::SkillDetail {
                    skill,
                    script: script.clone(),
                },
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&detail)?);
            } else {
                for line in skill_detail_lines(&detail, script.as_deref()) {
                    println!("{line}");
                }
            }
        }
        SkillCommand::Update {
            skill,
            description,
            body,
            scripts_dir,
            clear_scripts,
            json,
        } => {
            let scripts = if clear_scripts {
                Some(Vec::new())
            } else if let Some(dir) = scripts_dir.as_deref() {
                Some(read_standalone_scripts_directory(dir)?)
            } else {
                None
            };
            let (description, body) = match (description, body) {
                (Some(description), Some(body)) => (description, body),
                (description, body) => {
                    let current: SkillDetail = client::command_typed(
                        &credential,
                        CommandCall::SkillDetail {
                            skill,
                            script: None,
                        },
                    )
                    .await?;
                    (
                        description.unwrap_or(current.description),
                        body.unwrap_or(current.body),
                    )
                }
            };
            let result: SkillUpdateSummary = client::command_typed(
                &credential,
                CommandCall::SkillUpdate(SkillUpdate {
                    skill,
                    description,
                    body,
                    scripts,
                }),
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!(
                    "Updated skill {} ({}) with {} script(s).",
                    result.skill,
                    escape_text(&result.name),
                    result.scripts.len()
                );
            }
        }
        SkillCommand::Remove { skill } => {
            let result: SkillRemoveResult =
                client::command_typed(&credential, CommandCall::SkillRemove { skill }).await?;
            println!("Removed skill {}.", result.name);
        }
    }

    Ok(())
}

/// The largest `SKILL.md` a skill directory carries: its frontmatter and its
/// body. The Space holds the body to its own limit; this bound refuses a stray
/// file before its bytes are read.
#[cfg(unix)]
const MAX_SKILL_DOCUMENT_BYTES: u64 = 256 * 1024;
/// The largest script a skill directory carries. The Space refuses the same
/// size, so the CLI reports it before it uploads.
#[cfg(unix)]
const MAX_SKILL_SCRIPT_BYTES: u64 = 64 * 1024;
/// The most scripts a skill directory carries. The Space refuses the same
/// count, so the CLI reports it before it uploads.
#[cfg(unix)]
const MAX_SKILL_SCRIPTS: usize = 16;

/// Reads a skill's directory: its `SKILL.md`, and every file directly in its
/// `scripts/` folder.
///
/// Nothing here follows a symlink. A link at any level — the directory itself,
/// `SKILL.md`, `scripts/`, or an entry in it — could carry a file the user
/// never picked, so every level must be the real thing.
///
/// On Unix the directory is opened once, and every member is opened relative
/// to that descriptor through `/proc/self/fd/<dir_fd>/<name>`. The metadata
/// that authorizes a read is the opened handle's own metadata, and the bytes
/// come from that same handle, so replacing a path between the check and the
/// read cannot redirect the upload. Every read is bounded on the stream, so a
/// file that grows after its metadata is taken is still refused.
#[cfg(unix)]
fn read_skill_directory(path: &std::path::Path) -> Result<(String, Vec<SkillAddScript>)> {
    let directory = open_skill_directory(path)?;
    Ok((
        read_skill_document(&directory, path)?,
        read_skill_scripts(&directory, path)?,
    ))
}

/// A platform with no directory descriptor to read through refuses the
/// import instead of checking a pathname and later reopening it.
///
/// The Unix path above opens the directory once and reads every member through
/// its descriptor, so the metadata that authorizes a read and the bytes read
/// are the same object. This build has no such handle elsewhere, so it fails
/// closed rather than upload whatever a racing writer put at the path.
#[cfg(not(unix))]
fn read_skill_directory(_path: &std::path::Path) -> Result<(String, Vec<SkillAddScript>)> {
    bail!("adding a skill from a directory needs a Unix platform yet")
}

/// Reads every script file directly in `path` for `neha skill update --scripts-dir`.
#[cfg(unix)]
fn read_standalone_scripts_directory(path: &std::path::Path) -> Result<Vec<SkillAddScript>> {
    let scripts = open_skill_directory(path)?;
    read_scripts_from_handle(&scripts, path)
}

#[cfg(not(unix))]
fn read_standalone_scripts_directory(_path: &std::path::Path) -> Result<Vec<SkillAddScript>> {
    bail!("updating skill scripts from a directory needs a Unix platform yet")
}

/// The path of an opened descriptor. It names the object the descriptor holds,
/// whatever happens to the pathname it was opened from.
#[cfg(unix)]
fn descriptor_path(file: &std::fs::File) -> std::path::PathBuf {
    use std::os::fd::AsRawFd as _;

    std::path::PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

/// The path of one member of an opened directory, resolved through the
/// directory's descriptor rather than through its pathname.
#[cfg(unix)]
fn descriptor_member_path(directory: &std::fs::File, name: &std::ffi::OsStr) -> std::path::PathBuf {
    descriptor_path(directory).join(name)
}

/// Opens one member of an opened directory with `flags`, never following a
/// final symlink. The caller checks and reads the returned handle, so a
/// replacement after the check cannot change what is read.
#[cfg(unix)]
fn open_directory_member(
    directory: &std::fs::File,
    name: &std::ffi::OsStr,
    flags: libc::c_int,
) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;

    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(descriptor_member_path(directory, name))
}

/// Returns whether the pathname itself is a symlink, without following it.
/// A final symlink opened with `O_DIRECTORY | O_NOFOLLOW` is reported as
/// `ENOTDIR` on Linux, so this only picks the message of a refusal that already
/// happened; nothing is read through it.
#[cfg(unix)]
fn is_symlink(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
}

/// Opens the skill directory itself as a directory, never a symlink to one.
/// It is the descriptor every member below is opened through.
#[cfg(unix)]
fn open_skill_directory(path: &std::path::Path) -> Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;

    match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(directory) => Ok(directory),
        Err(error) => match error.raw_os_error() {
            Some(libc::ELOOP) => bail!("{} is a symlink, which is not followed", path.display()),
            Some(libc::ENOTDIR) if is_symlink(path) => {
                bail!("{} is a symlink, which is not followed", path.display())
            }
            Some(libc::ENOTDIR | libc::ENOENT) => {
                bail!("{} is not a directory", path.display())
            }
            _ => Err(error).with_context(|| format!("{} cannot be read", path.display())),
        },
    }
}

/// Reads the skill's `SKILL.md` through the skill directory's descriptor: one
/// regular file, checked and bounded on the same opened handle that is read.
#[cfg(unix)]
fn read_skill_document(directory: &std::fs::File, path: &std::path::Path) -> Result<String> {
    let document = path.join("SKILL.md");
    let mut skill_file = match open_directory_member(
        directory,
        std::ffi::OsStr::new("SKILL.md"),
        libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
    ) {
        Ok(file) => file,
        Err(error) => match error.raw_os_error() {
            Some(libc::ENOENT) => bail!("{} has no SKILL.md", path.display()),
            Some(libc::ELOOP) => {
                bail!("{} is a symlink, which is not followed", document.display())
            }
            // A directory, or a socket that cannot be opened, is not a file.
            Some(libc::EISDIR | libc::ENXIO) => {
                bail!("{} is not a regular file", document.display())
            }
            _ => {
                return Err(error)
                    .with_context(|| format!("{} cannot be read", document.display()));
            }
        },
    };
    let metadata = skill_file
        .metadata()
        .with_context(|| format!("{} cannot be read", document.display()))?;
    if !metadata.is_file() {
        bail!("{} is not a regular file", document.display());
    }
    if metadata.len() > MAX_SKILL_DOCUMENT_BYTES {
        bail!(
            "{} is {} bytes; a skill document is at most {MAX_SKILL_DOCUMENT_BYTES} bytes",
            document.display(),
            metadata.len()
        );
    }
    let Some(bytes) = read_within_limit(&mut skill_file, MAX_SKILL_DOCUMENT_BYTES)
        .with_context(|| format!("{} cannot be read", document.display()))?
    else {
        bail!(
            "{} holds more than {MAX_SKILL_DOCUMENT_BYTES} bytes; a skill document is at most \
             {MAX_SKILL_DOCUMENT_BYTES} bytes",
            document.display()
        );
    };
    String::from_utf8(bytes).with_context(|| format!("{} is not readable text", document.display()))
}

/// Reads every file directly in the skill's `scripts/` folder, bounded the way
/// the Space bounds them.
///
/// A `scripts/` that is absent carries no scripts; one that is a symlink, or is
/// not a directory, is refused. Every entry is opened relative to the
/// `scripts/` descriptor and checked by its opened handle: a folder is not a
/// script, a symlink and a special file are refused, and a regular file's bytes
/// are read from the handle that was checked.
#[cfg(unix)]
fn read_skill_scripts(
    directory: &std::fs::File,
    path: &std::path::Path,
) -> Result<Vec<SkillAddScript>> {
    let scripts_dir = path.join("scripts");
    let Some(scripts) = open_scripts_directory(directory, &scripts_dir)? else {
        return Ok(Vec::new());
    };
    read_scripts_from_handle(&scripts, &scripts_dir)
}

/// Reads regular script files directly under an already-opened directory handle.
#[cfg(unix)]
fn read_scripts_from_handle(
    scripts: &std::fs::File,
    scripts_dir: &std::path::Path,
) -> Result<Vec<SkillAddScript>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(descriptor_path(scripts))
        .with_context(|| format!("{} cannot be read", scripts_dir.display()))?
    {
        let entry = entry.with_context(|| format!("{} cannot be read", scripts_dir.display()))?;
        names.push(entry.file_name());
    }
    names.sort();
    // Open every entry first: the opened handle's metadata decides what is a
    // script and what is refused, and the handles that pass are the ones read
    // below. No script's bytes are read until the count is within the limit.
    let mut opened: Vec<(std::ffi::OsString, std::fs::File, std::fs::Metadata)> = Vec::new();
    for name in names {
        let shown = scripts_dir.join(&name);
        let file = match open_directory_member(
            scripts,
            &name,
            libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        ) {
            Ok(file) => file,
            Err(error) => match error.raw_os_error() {
                // The entry vanished between the listing and the open.
                Some(libc::ENOENT) => continue,
                Some(libc::ELOOP) => {
                    bail!("{} is a symlink, which is not followed", shown.display())
                }
                // A folder in `scripts/` is not a script, as it has never been one.
                Some(libc::EISDIR) => continue,
                // A socket cannot be opened, and is not a regular file.
                Some(libc::ENXIO) => bail!("{} is not a regular file", shown.display()),
                _ => {
                    return Err(error)
                        .with_context(|| format!("{} cannot be read", shown.display()));
                }
            },
        };
        let metadata = file
            .metadata()
            .with_context(|| format!("{} cannot be read", shown.display()))?;
        // A directory does not open through `O_NOFOLLOW` on every platform, so
        // the opened handle may be the first thing to say it is a folder.
        if metadata.is_dir() {
            continue;
        }
        if !metadata.is_file() {
            bail!("{} is not a regular file", shown.display());
        }
        opened.push((name, file, metadata));
        if opened.len() > MAX_SKILL_SCRIPTS {
            bail!("a skill carries at most {MAX_SKILL_SCRIPTS} scripts");
        }
    }
    let mut scripts = Vec::with_capacity(opened.len());
    for (name, mut file, metadata) in opened {
        let shown = scripts_dir.join(&name);
        if metadata.len() > MAX_SKILL_SCRIPT_BYTES {
            bail!(
                "{} is {} bytes; a script is at most {MAX_SKILL_SCRIPT_BYTES} bytes",
                shown.display(),
                metadata.len()
            );
        }
        let Some(bytes) = read_within_limit(&mut file, MAX_SKILL_SCRIPT_BYTES)
            .with_context(|| format!("{} cannot be read", shown.display()))?
        else {
            bail!(
                "{} holds more than {MAX_SKILL_SCRIPT_BYTES} bytes; a script is at most \
                 {MAX_SKILL_SCRIPT_BYTES} bytes",
                shown.display()
            );
        };
        let content = String::from_utf8(bytes)
            .with_context(|| format!("{} is not readable text", shown.display()))?;
        let name = name
            .to_str()
            .context("a script name is not text")?
            .to_owned();
        scripts.push(SkillAddScript { name, content });
    }
    Ok(scripts)
}

/// Opens the skill's `scripts/` folder relative to the skill directory.
/// `None` means there is no `scripts/` entry; a symlink there, or anything else
/// that is not a directory, is refused.
#[cfg(unix)]
fn open_scripts_directory(
    directory: &std::fs::File,
    shown: &std::path::Path,
) -> Result<Option<std::fs::File>> {
    let name = std::ffi::OsStr::new("scripts");
    match open_directory_member(
        directory,
        name,
        libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
    ) {
        Ok(scripts) => Ok(Some(scripts)),
        Err(error) => match error.raw_os_error() {
            Some(libc::ENOENT) => Ok(None),
            Some(libc::ELOOP) => bail!("{} is a symlink, which is not followed", shown.display()),
            Some(libc::ENOTDIR) if is_symlink(&descriptor_member_path(directory, name)) => {
                bail!("{} is a symlink, which is not followed", shown.display())
            }
            Some(libc::ENOTDIR) => bail!("{} is not a directory", shown.display()),
            _ => Err(error).with_context(|| format!("{} cannot be read", shown.display())),
        },
    }
}

/// Reads at most `limit` bytes from an opened file.
///
/// `None` means the file held more than `limit` bytes: its bytes are refused
/// rather than truncated or uploaded. The bound applies to the stream, not only
/// to the size the metadata reported before the read, so a file that grows
/// after that snapshot cannot grow past the limit.
#[cfg(unix)]
fn read_within_limit(file: &mut std::fs::File, limit: u64) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read as _;

    let mut bytes = Vec::new();
    let mut bounded = std::io::Read::take(file, limit + 1);
    bounded.read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= limit).then_some(bytes))
}

/// One row per skill: skill, library, name, and what it does.
fn skill_rows(list: &[Skill]) -> Vec<String> {
    list.iter().map(skill_row).collect()
}

/// Formats one skill as a single line.
fn skill_row(skill: &Skill) -> String {
    let library = match skill.library {
        SkillLibrary::Bot => skill
            .bot
            .map_or_else(|| "bot".to_owned(), |bot| format!("bot {bot}")),
        SkillLibrary::Space => "space".to_owned(),
    };
    format!(
        "{}  {library}  {}  {} script(s)  {}",
        skill.id,
        skill.name,
        skill.scripts.len(),
        skill.description
    )
}

/// Formats `neha skill show` output for either the skill summary or one script.
fn skill_detail_lines(detail: &SkillDetail, requested_script: Option<&str>) -> Vec<String> {
    if let Some(script_name) = requested_script {
        if let Some(found) = detail
            .scripts
            .iter()
            .find(|script| script.name == script_name)
        {
            if let Some(content) = found.content.as_deref() {
                return vec![content.to_owned()];
            }
            return vec![format!(
                "{}  sha256 {}  (content omitted)",
                escape_text(&found.name),
                escape_text(&found.sha256)
            )];
        }
        return vec![format!("No script named {}.", escape_text(script_name))];
    }

    let library = match detail.library {
        SkillLibrary::Bot => detail
            .bot
            .map_or_else(|| "bot".to_owned(), |bot| format!("bot {bot}")),
        SkillLibrary::Space => "space".to_owned(),
    };
    let mut lines = vec![
        format!(
            "{}  {}  ({library})",
            detail.skill,
            escape_text(&detail.name)
        ),
        format!("description: {}", escape_text(&detail.description)),
    ];
    if !detail.scripts.is_empty() {
        let names: Vec<String> = detail
            .scripts
            .iter()
            .map(|script| escape_text(&script.name))
            .collect();
        lines.push(format!("scripts: {}", names.join(", ")));
    }
    if !detail.references.is_empty() {
        let names: Vec<String> = detail
            .references
            .iter()
            .map(|file| escape_text(&file.name))
            .collect();
        lines.push(format!("references: {}", names.join(", ")));
    }
    if !detail.assets.is_empty() {
        let names: Vec<String> = detail
            .assets
            .iter()
            .map(|file| escape_text(&file.name))
            .collect();
        lines.push(format!("assets: {}", names.join(", ")));
    }
    if detail.truncated == Some(true) {
        lines.push("note: script contents truncated; pass --script <name> to read one.".to_owned());
    }
    if !detail.body.is_empty() {
        lines.push(String::new());
        lines.push(detail.body.clone());
    }
    lines
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::id::Id;

    use super::super::{Cli, Top};
    #[cfg(unix)]
    use super::{
        MAX_SKILL_DOCUMENT_BYTES, MAX_SKILL_SCRIPT_BYTES, MAX_SKILL_SCRIPTS, read_within_limit,
    };
    use super::{SkillCommand, read_skill_directory};

    /// Parses a CLI command line.
    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    #[test]
    fn the_skill_commands_parse() {
        let bot = Id::new();
        let bot_text = bot.to_string();
        let skill = Id::new();
        let skill_text = skill.to_string();

        match parse(&["skill", "add", "/tmp/skills/weekly"]) {
            Top::Skill {
                command: SkillCommand::Add { path, bot: None },
            } => assert_eq!(path, std::path::Path::new("/tmp/skills/weekly")),
            _ => panic!("skill add did not parse"),
        }
        match parse(&[
            "skill",
            "add",
            "/tmp/skills/weekly",
            "--bot",
            bot_text.as_str(),
        ]) {
            Top::Skill {
                command:
                    SkillCommand::Add {
                        bot: Some(shown), ..
                    },
            } => assert_eq!(shown, bot),
            _ => panic!("skill add --bot did not parse"),
        }
        match parse(&["skill", "list"]) {
            Top::Skill {
                command: SkillCommand::List { bot: None },
            } => {}
            _ => panic!("skill list did not parse"),
        }
        match parse(&["skill", "remove", skill_text.as_str()]) {
            Top::Skill {
                command: SkillCommand::Remove { skill: shown },
            } => assert_eq!(shown, skill),
            _ => panic!("skill remove did not parse"),
        }
        assert!(Cli::try_parse_from(["neha", "skill", "add"]).is_err());
    }

    #[test]
    #[cfg(unix)]
    fn a_skill_directory_reads_its_document_and_scripts() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("SKILL.md"),
            "---\nname: hello\ndescription: Say hello.\n---\nRun it.",
        )
        .unwrap();
        std::fs::create_dir(directory.path().join("scripts")).unwrap();
        std::fs::write(
            directory.path().join("scripts").join("hello.sh"),
            "printf hi",
        )
        .unwrap();
        std::fs::write(directory.path().join("notes.txt"), "not a script").unwrap();
        let (document, scripts) = read_skill_directory(directory.path()).unwrap();
        assert!(document.contains("name: hello"));
        assert_eq!(scripts.len(), 1, "only scripts/ holds scripts: {scripts:?}");
        assert_eq!(scripts[0].name, "hello.sh");
        assert_eq!(scripts[0].content, "printf hi");

        // A directory without SKILL.md is not a skill.
        let empty = tempfile::tempdir().unwrap();
        assert!(read_skill_directory(empty.path()).is_err());
        assert!(read_skill_directory(&directory.path().join("missing")).is_err());
    }

    /// A platform without directory descriptors refuses a directory import
    /// instead of uploading whatever a racing writer put at a path.
    #[cfg(not(unix))]
    #[test]
    fn a_skill_directory_import_is_refused_off_unix() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("SKILL.md"),
            "---\nname: hello\ndescription: Say hello.\n---\nRun it.",
        )
        .unwrap();
        let error = read_skill_directory(directory.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("Unix platform"), "{error}");
    }

    /// A skill directory with a `SKILL.md` and one script in `scripts/`.
    #[cfg(unix)]
    fn skill_directory() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("SKILL.md"),
            "---\nname: hello\ndescription: Say hello.\n---\nRun it.",
        )
        .unwrap();
        std::fs::create_dir(directory.path().join("scripts")).unwrap();
        std::fs::write(
            directory.path().join("scripts").join("hello.sh"),
            "printf hi",
        )
        .unwrap();
        directory
    }

    /// A skill directory that is itself a symlink is refused: the link could
    /// name a folder the user never picked.
    #[test]
    #[cfg(unix)]
    fn a_symlinked_skill_directory_is_refused() {
        let real = skill_directory();
        let holder = tempfile::tempdir().unwrap();
        let link = holder.path().join("skill");
        std::os::unix::fs::symlink(real.path(), &link).unwrap();

        let error = read_skill_directory(&link).unwrap_err().to_string();
        assert!(error.contains("is a symlink"), "{error}");
    }

    /// A `SKILL.md` that is a symlink is refused, so a skill cannot carry a
    /// document that lives outside the directory the user picked.
    #[test]
    #[cfg(unix)]
    fn a_symlinked_skill_document_is_refused() {
        let directory = skill_directory();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(
            outside.path().join("elsewhere.md"),
            "---\nname: away\ndescription: Not picked.\n---\n",
        )
        .unwrap();
        std::fs::remove_file(directory.path().join("SKILL.md")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("elsewhere.md"),
            directory.path().join("SKILL.md"),
        )
        .unwrap();

        let error = read_skill_directory(directory.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("is a symlink"), "{error}");
    }

    /// A `scripts/` that is a symlink is refused, so a skill cannot carry
    /// scripts that live outside the directory the user picked.
    #[test]
    #[cfg(unix)]
    fn a_symlinked_scripts_folder_is_refused() {
        let directory = skill_directory();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("away.sh"), "printf away").unwrap();
        std::fs::remove_dir_all(directory.path().join("scripts")).unwrap();
        std::os::unix::fs::symlink(outside.path(), directory.path().join("scripts")).unwrap();

        let error = read_skill_directory(directory.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("is a symlink"), "{error}");
    }

    /// A script that is a symlink is refused, whatever it points at.
    #[test]
    #[cfg(unix)]
    fn a_symlinked_script_is_refused() {
        let directory = skill_directory();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("away.sh"), "printf away").unwrap();
        std::fs::remove_file(directory.path().join("scripts").join("hello.sh")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("away.sh"),
            directory.path().join("scripts").join("hello.sh"),
        )
        .unwrap();

        let error = read_skill_directory(directory.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("is a symlink"), "{error}");
    }

    /// A script that is not a regular file is refused: reading a FIFO can block
    /// forever, and a socket or a device is not a file the user picked.
    #[test]
    #[cfg(unix)]
    fn a_script_that_is_not_a_regular_file_is_refused() {
        let directory = skill_directory();
        let fifo = directory.path().join("scripts").join("pipe.sh");
        let Ok(made) = std::process::Command::new("mkfifo").arg(&fifo).status() else {
            return; // No mkfifo here, so the check is not exercised.
        };
        assert!(made.success(), "mkfifo did not make a FIFO");

        let error = read_skill_directory(directory.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("is not a regular file"), "{error}");
    }

    /// A `SKILL.md` past the bound is refused before it is read, and the
    /// message names the limit.
    #[test]
    #[cfg(unix)]
    fn an_oversized_skill_document_is_refused() {
        let directory = skill_directory();
        std::fs::write(
            directory.path().join("SKILL.md"),
            "x".repeat(MAX_SKILL_DOCUMENT_BYTES as usize + 1),
        )
        .unwrap();

        let error = read_skill_directory(directory.path())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("at most {} bytes", MAX_SKILL_DOCUMENT_BYTES)),
            "{error}"
        );
    }

    /// A script past the bound is refused before it is read, and the message
    /// names the limit.
    #[test]
    #[cfg(unix)]
    fn an_oversized_script_is_refused() {
        let directory = skill_directory();
        std::fs::write(
            directory.path().join("scripts").join("hello.sh"),
            "x".repeat(MAX_SKILL_SCRIPT_BYTES as usize + 1),
        )
        .unwrap();

        let error = read_skill_directory(directory.path())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("at most {} bytes", MAX_SKILL_SCRIPT_BYTES)),
            "{error}"
        );
    }

    /// A file that holds more than the limit is refused by the read bound
    /// itself, not only by the size the metadata reported before the read, so a
    /// file that grows after that snapshot cannot be uploaded past the bound.
    #[test]
    #[cfg(unix)]
    fn a_file_that_grows_past_the_limit_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let grown = directory.path().join("grown.sh");
        std::fs::write(&grown, "x".repeat(MAX_SKILL_SCRIPT_BYTES as usize + 1)).unwrap();
        let mut file = std::fs::File::open(&grown).unwrap();
        assert!(
            read_within_limit(&mut file, MAX_SKILL_SCRIPT_BYTES)
                .unwrap()
                .is_none(),
            "a file holding more than the limit is refused"
        );

        // A file exactly at the limit is still read whole.
        let exact = directory.path().join("exact.sh");
        std::fs::write(&exact, "x".repeat(MAX_SKILL_SCRIPT_BYTES as usize)).unwrap();
        let mut file = std::fs::File::open(&exact).unwrap();
        let bytes = read_within_limit(&mut file, MAX_SKILL_SCRIPT_BYTES)
            .unwrap()
            .expect("a file at the limit is read");
        assert_eq!(bytes.len() as u64, MAX_SKILL_SCRIPT_BYTES);
    }

    /// More scripts than a skill carries is refused before any of them is read.
    #[test]
    #[cfg(unix)]
    fn too_many_scripts_are_refused() {
        let directory = skill_directory();
        for index in 0..=MAX_SKILL_SCRIPTS {
            std::fs::write(
                directory
                    .path()
                    .join("scripts")
                    .join(format!("script-{index:02}.sh")),
                "printf hi",
            )
            .unwrap();
        }

        let error = read_skill_directory(directory.path())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("at most {} scripts", MAX_SKILL_SCRIPTS)),
            "{error}"
        );
    }

    /// A skill with no `scripts/` folder, or one holding only folders, carries
    /// no scripts.
    #[test]
    #[cfg(unix)]
    fn a_skill_without_scripts_carries_none() {
        let bare = skill_directory();
        std::fs::remove_dir_all(bare.path().join("scripts")).unwrap();
        let (_, scripts) = read_skill_directory(bare.path()).unwrap();
        assert!(scripts.is_empty(), "{scripts:?}");

        let folders = skill_directory();
        std::fs::create_dir(folders.path().join("scripts").join("helpers")).unwrap();
        std::fs::write(
            folders
                .path()
                .join("scripts")
                .join("helpers")
                .join("helper.sh"),
            "printf help",
        )
        .unwrap();
        let (_, scripts) = read_skill_directory(folders.path()).unwrap();
        assert_eq!(scripts.len(), 1, "only scripts/ holds scripts: {scripts:?}");
        assert_eq!(scripts[0].name, "hello.sh");
    }
}
