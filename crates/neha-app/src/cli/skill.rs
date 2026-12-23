//! The `neha skill` command family.

use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::record::SkillLibrary;
use neha::surface::{
    CommandCall, SkillAdd, SkillAddScript, SkillDraftConfirm, SkillDraftDismiss, SkillDraftShow,
    SkillSaveUndo, SkillUpdate,
};
use neha_space::commands::responses::{
    Skill, SkillAddResult, SkillDetail, SkillDraftConfirmResult, SkillDraftDismissResult,
    SkillDraftView, SkillRemoveResult, SkillSaveUndoResult, SkillUpdateSummary,
};

use super::escape_text;
use super::resolve::{confirm_destructive, resolve_bot, resolve_skill};
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum SkillCommand {
    /// Add a skill from a directory that holds a SKILL.md and its scripts.
    Add {
        /// The skill's directory: SKILL.md, and scripts directly in scripts/.
        path: PathBuf,
        /// The Bot whose library holds it (id or exact name); without it the
        /// Space's library holds it, which only the Admin may add to.
        #[arg(long)]
        bot: Option<String>,
    },
    /// Show one skill's document and scripts, or read one script by name.
    Show {
        /// The skill identifier or exact name.
        skill: String,
        /// Read one exact script by file name instead of the skill summary.
        #[arg(long)]
        script: Option<String>,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Update a custom skill from a directory or inline description/body/script flags.
    #[command(group(
        clap::ArgGroup::new("skill_update_fields")
            .args(["path", "description", "body", "body_file", "scripts_dir", "clear_scripts"])
            .required(true)
            .multiple(true)
    ))]
    Update {
        /// The skill identifier or exact name.
        skill: String,
        /// Optional skill directory containing SKILL.md and scripts/.
        #[arg(
            value_name = "DIR",
            conflicts_with_all = ["description", "body", "body_file", "scripts_dir", "clear_scripts"]
        )]
        path: Option<PathBuf>,
        /// Replace the skill's description (keeps existing if omitted).
        #[arg(long)]
        description: Option<String>,
        /// Replace the skill's Markdown body without frontmatter.
        #[arg(long, conflicts_with = "body_file")]
        body: Option<String>,
        /// Read replacement Markdown body from a file.
        #[arg(long, value_name = "PATH", conflicts_with = "body")]
        body_file: Option<PathBuf>,
        /// Replace the skill's scripts with the regular files directly in DIR.
        #[arg(long, value_name = "DIR", conflicts_with = "clear_scripts")]
        scripts_dir: Option<PathBuf>,
        /// Remove every script from the skill.
        #[arg(long, conflicts_with = "scripts_dir")]
        clear_scripts: bool,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List skills: the Space's and your Bots', or one Bot's enabled skills.
    List {
        /// Only the skills this Bot may use (id or exact name).
        #[arg(long)]
        bot: Option<String>,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Remove a skill from its library.
    Remove {
        /// The skill identifier or exact name.
        skill: String,
        /// Remove without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Show, save, or dismiss one Skill draft a Bot staged for your approval.
    Draft {
        #[command(subcommand)]
        command: SkillDraftCommand,
    },
    /// Undo one saved Skill change, restoring the skill as it was before.
    Undo {
        /// The snapshot reference shown when the Skill was saved.
        snapshot: String,
    },
}

#[derive(Subcommand)]
pub(super) enum SkillDraftCommand {
    /// Show the full text and scripts of one Skill draft.
    Show {
        /// The draft reference shown on the Skill card.
        draft: String,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Save one pending Skill draft, optionally adjusting its title or purpose.
    Confirm {
        /// The draft reference shown on the Skill card.
        draft: String,
        /// Replace the draft's title.
        #[arg(long)]
        title: Option<String>,
        /// Replace the draft's one-line purpose.
        #[arg(long)]
        description: Option<String>,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Dismiss one pending Skill draft without saving it.
    Dismiss {
        /// The draft reference shown on the Skill card.
        draft: String,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Adds, shows, updates, lists, and removes skills.
pub(super) async fn run(command: SkillCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        SkillCommand::Add { path, bot } => {
            let bot = match bot {
                Some(raw) => Some(resolve_bot(&credential, &raw).await?),
                None => None,
            };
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
        SkillCommand::Show {
            skill,
            script,
            json,
        } => {
            let skill_id = resolve_skill(&credential, &skill).await?;
            let detail: SkillDetail = client::command_typed(
                &credential,
                CommandCall::SkillDetail {
                    skill: skill_id,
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
            path,
            description,
            body,
            body_file,
            scripts_dir,
            clear_scripts,
            json,
        } => {
            let skill_id = resolve_skill(&credential, &skill).await?;
            let update = if let Some(dir) = path {
                let (document, scripts) = read_skill_directory(&dir)?;
                let parsed = neha_space::skills::parse(&document).context("invalid SKILL.md")?;
                SkillUpdate {
                    skill: skill_id,
                    description: parsed.description,
                    body: parsed.body,
                    scripts: Some(scripts),
                }
            } else {
                let scripts = if clear_scripts {
                    Some(Vec::new())
                } else if let Some(dir) = scripts_dir.as_deref() {
                    Some(read_standalone_scripts_directory(dir)?)
                } else {
                    None
                };
                let body_override = match (body, body_file) {
                    (Some(text), None) => Some(text),
                    (None, Some(file)) => Some(
                        std::fs::read_to_string(&file)
                            .with_context(|| format!("cannot read {}", file.display()))?,
                    ),
                    (None, None) => None,
                    (Some(_), Some(_)) => unreachable!("clap enforces conflict"),
                };
                let (next_description, next_body) = match (description, body_override) {
                    (Some(description), Some(body)) => (description, body),
                    (description, body) => {
                        let current: SkillDetail = client::command_typed(
                            &credential,
                            CommandCall::SkillDetail {
                                skill: skill_id,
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
                SkillUpdate {
                    skill: skill_id,
                    description: next_description,
                    body: next_body,
                    scripts,
                }
            };
            let result: SkillUpdateSummary =
                client::command_typed(&credential, CommandCall::SkillUpdate(update)).await?;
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
        SkillCommand::List { bot, json } => {
            let bot_id = match bot {
                Some(raw) => Some(resolve_bot(&credential, &raw).await?),
                None => None,
            };
            let list: Vec<Skill> =
                client::command_typed(&credential, CommandCall::SkillList { bot: bot_id }).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            for row in skill_rows(&list) {
                println!("{row}");
            }
        }
        SkillCommand::Remove { skill, yes } => {
            let skill_id = resolve_skill(&credential, &skill).await?;
            confirm_destructive(yes, &format!("Remove skill {skill_id}?"))?;
            let result: SkillRemoveResult =
                client::command_typed(&credential, CommandCall::SkillRemove { skill: skill_id })
                    .await?;
            println!("Removed skill {}.", result.name);
        }
        SkillCommand::Draft { command } => {
            run_draft(&credential, command).await?;
        }
        SkillCommand::Undo { snapshot } => {
            let result: SkillSaveUndoResult = client::command_typed(
                &credential,
                CommandCall::SkillSaveUndo(SkillSaveUndo { snapshot }),
            )
            .await?;
            if result.removed {
                println!(
                    "Undone: removed the newly saved skill {} ({}).",
                    escape_text(&result.name),
                    result.skill
                );
            } else {
                println!(
                    "Undone: restored the previous version of skill {} ({}).",
                    escape_text(&result.name),
                    result.skill
                );
            }
        }
    }

    Ok(())
}

/// Shows, saves, or dismisses one Skill draft.
async fn run_draft(credential: &Credential, command: SkillDraftCommand) -> Result<()> {
    match command {
        SkillDraftCommand::Show { draft, json } => {
            let view: SkillDraftView = client::command_typed(
                credential,
                CommandCall::SkillDraftShow(SkillDraftShow { draft }),
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&view)?);
            } else {
                for line in skill_draft_lines(&view) {
                    println!("{line}");
                }
            }
        }
        SkillDraftCommand::Confirm {
            draft,
            title,
            description,
            json,
        } => {
            let result: SkillDraftConfirmResult = client::command_typed(
                credential,
                CommandCall::SkillDraftConfirm(SkillDraftConfirm {
                    draft,
                    title,
                    description,
                }),
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                let verb = if result.updated { "Updated" } else { "Saved" };
                let library = match result.library {
                    SkillLibrary::Bot => "Bot",
                    SkillLibrary::Space => "Space",
                };
                println!(
                    "{verb} skill {} ({}) in the {library} library.",
                    escape_text(&result.title),
                    result.skill
                );
            }
        }
        SkillDraftCommand::Dismiss { draft, json } => {
            let result: SkillDraftDismissResult = client::command_typed(
                credential,
                CommandCall::SkillDraftDismiss(SkillDraftDismiss { draft }),
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else if result.dismissed {
                println!("Dismissed the Skill draft {}.", result.draft);
            } else {
                println!("The Skill draft {} was already handled.", result.draft);
            }
        }
    }
    Ok(())
}

/// Formats `neha skill draft show` as the human-readable draft it names.
///
/// The output names the plain-language title, purpose, steps, scope, and
/// reminders, then the commands that reach the same choice; it never prints
/// internal file or format jargon.
fn skill_draft_lines(view: &SkillDraftView) -> Vec<String> {
    let mut lines = vec![
        format!("Draft {}", view.draft),
        format!("Title: {}", escape_text(&view.title)),
        format!("Purpose: {}", escape_text(&view.description)),
    ];
    if !view.summary_steps.is_empty() {
        lines.push("Steps:".to_owned());
        for (index, step) in view.summary_steps.iter().enumerate() {
            lines.push(format!("  {}. {}", index + 1, escape_text(step)));
        }
    }
    match view.scope {
        SkillLibrary::Bot => lines.push("Saves to: this Bot.".to_owned()),
        SkillLibrary::Space => lines.push("Saves to: the current Space.".to_owned()),
    }
    if view.updated {
        lines.push("Updates an existing skill.".to_owned());
    }
    if !view.scripts.is_empty() {
        let names = view
            .scripts
            .iter()
            .map(|script| escape_text(&script.name))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!(
            "Includes {} script(s) ({names}); you will still be asked before they run on your computer the first time.",
            view.scripts.len()
        ));
    }
    if view
        .reasons
        .contains(&neha::record::SkillSaveReason::ExternalContent)
    {
        lines.push("This task read external content; check the steps before saving.".to_owned());
    }
    if !view.body.is_empty() {
        lines.push(String::new());
        lines.push(view.body.clone());
    }
    for script in &view.scripts {
        lines.push(String::new());
        lines.push(format!("Script {}:", escape_text(&script.name)));
        lines.push(script.content.clone());
    }
    lines.push(String::new());
    lines.push(format!(
        "Confirm with: neha skill draft confirm {}",
        view.draft
    ));
    lines.push(format!(
        "Dismiss with: neha skill draft dismiss {}",
        view.draft
    ));
    lines
}

/// The largest `SKILL.md` a skill directory carries: its frontmatter and its
/// body. The Space holds the body to its own limit; this bound refuses a stray
/// file before its bytes are read.
const MAX_SKILL_DOCUMENT_BYTES: u64 = 256 * 1024;
/// The largest script a skill directory carries. The Space refuses the same
/// size, so the CLI reports it before it uploads.
const MAX_SKILL_SCRIPT_BYTES: u64 = 64 * 1024;
/// The most scripts a skill directory carries. The Space refuses the same
/// count, so the CLI reports it before it uploads.
const MAX_SKILL_SCRIPTS: usize = 16;

/// Reads a skill's directory: its `SKILL.md`, and every file directly in its
/// `scripts/` folder.
///
/// Nothing here follows a symlink. A link at any level — the directory itself,
/// `SKILL.md`, `scripts/`, or an entry in it — could carry a file the user
/// never picked, so every level must be the real thing.
///
/// On Unix (Linux and macOS) the directory is opened once via `rustix::fs::openat`
/// with `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`, and every member is opened and
/// enumerated relative to that descriptor with zero `unsafe` and without relying
/// on Linux-specific `/proc/self/fd`.
#[cfg(unix)]
fn read_skill_directory(path: &std::path::Path) -> Result<(String, Vec<SkillAddScript>)> {
    let directory = open_skill_directory(path)?;
    Ok((
        read_skill_document(&directory, path)?,
        read_skill_scripts(&directory, path)?,
    ))
}

#[cfg(unix)]
fn is_symlink_at(parent: rustix::fd::BorrowedFd<'_>, name: &std::ffi::OsStr) -> bool {
    rustix::fs::statat(parent, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|stat| {
        rustix::fs::FileType::from_raw_mode(stat.st_mode) == rustix::fs::FileType::Symlink
    })
}

/// Reads every script file directly in `path` for `neha skill update --scripts-dir`.
#[cfg(unix)]
fn read_standalone_scripts_directory(path: &std::path::Path) -> Result<Vec<SkillAddScript>> {
    let scripts_fd = open_skill_directory(path)?;
    read_scripts_from_fd(&scripts_fd, path)
}

#[cfg(windows)]
fn read_standalone_scripts_directory(path: &std::path::Path) -> Result<Vec<SkillAddScript>> {
    read_scripts_directory_windows(path)
}

#[cfg(not(any(unix, windows)))]
fn read_standalone_scripts_directory(_path: &std::path::Path) -> Result<Vec<SkillAddScript>> {
    bail!("updating skill scripts from a directory is not supported on this platform")
}

#[cfg(unix)]
fn is_symlink_path(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
}

#[cfg(unix)]
fn open_skill_directory(path: &std::path::Path) -> Result<rustix::fd::OwnedFd> {
    use rustix::fs::{CWD, Mode, OFlags, openat};
    use rustix::io::Errno;

    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    match openat(CWD, path, flags, Mode::empty()) {
        Ok(fd) => Ok(fd),
        Err(Errno::LOOP) => bail!("{} is a symlink, which is not followed", path.display()),
        Err(Errno::NOTDIR) if is_symlink_path(path) => {
            bail!("{} is a symlink, which is not followed", path.display())
        }
        Err(Errno::NOTDIR | Errno::NOENT) => bail!("{} is not a directory", path.display()),
        Err(error) => Err(std::io::Error::from(error))
            .with_context(|| format!("{} cannot be read", path.display())),
    }
}

#[cfg(unix)]
fn read_skill_document(directory: &rustix::fd::OwnedFd, path: &std::path::Path) -> Result<String> {
    use rustix::fd::AsFd as _;
    use rustix::fs::{Mode, OFlags, openat};
    use rustix::io::Errno;

    let document = path.join("SKILL.md");
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let fd = match openat(directory.as_fd(), "SKILL.md", flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => bail!("{} has no SKILL.md", path.display()),
        Err(Errno::LOOP) => bail!("{} is a symlink, which is not followed", document.display()),
        Err(Errno::ISDIR | Errno::NXIO) => bail!("{} is not a regular file", document.display()),
        Err(error) => {
            return Err(std::io::Error::from(error))
                .with_context(|| format!("{} cannot be read", document.display()));
        }
    };
    let mut skill_file = std::fs::File::from(fd);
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

#[cfg(unix)]
fn open_scripts_directory(
    directory: &rustix::fd::OwnedFd,
    shown: &std::path::Path,
) -> Result<Option<rustix::fd::OwnedFd>> {
    use rustix::fd::AsFd as _;
    use rustix::fs::{Mode, OFlags, openat};
    use rustix::io::Errno;

    let name = std::ffi::OsStr::new("scripts");
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    match openat(directory.as_fd(), name, flags, Mode::empty()) {
        Ok(fd) => Ok(Some(fd)),
        Err(Errno::NOENT) => Ok(None),
        Err(Errno::LOOP) => bail!("{} is a symlink, which is not followed", shown.display()),
        Err(Errno::NOTDIR) if is_symlink_at(directory.as_fd(), name) => {
            bail!("{} is a symlink, which is not followed", shown.display())
        }
        Err(Errno::NOTDIR) => bail!("{} is not a directory", shown.display()),
        Err(error) => Err(std::io::Error::from(error))
            .with_context(|| format!("{} cannot be read", shown.display())),
    }
}

#[cfg(unix)]
fn read_skill_scripts(
    directory: &rustix::fd::OwnedFd,
    path: &std::path::Path,
) -> Result<Vec<SkillAddScript>> {
    let scripts_dir = path.join("scripts");
    let Some(scripts_fd) = open_scripts_directory(directory, &scripts_dir)? else {
        return Ok(Vec::new());
    };
    read_scripts_from_fd(&scripts_fd, &scripts_dir)
}

/// Reads regular script files directly under an already-opened directory fd.
#[cfg(unix)]
fn read_scripts_from_fd(
    scripts_fd: &rustix::fd::OwnedFd,
    scripts_dir: &std::path::Path,
) -> Result<Vec<SkillAddScript>> {
    use std::os::unix::ffi::OsStrExt as _;

    use rustix::fd::AsFd as _;
    use rustix::fs::{Dir, Mode, OFlags, openat};
    use rustix::io::Errno;

    let mut names = Vec::new();
    let dir = Dir::read_from(scripts_fd.as_fd())
        .map_err(std::io::Error::from)
        .with_context(|| format!("{} cannot be read", scripts_dir.display()))?;
    for entry in dir {
        let entry = entry
            .map_err(std::io::Error::from)
            .with_context(|| format!("{} cannot be read", scripts_dir.display()))?;
        let raw_name = entry.file_name().to_bytes();
        if raw_name == b"." || raw_name == b".." {
            continue;
        }
        names.push(std::ffi::OsStr::from_bytes(raw_name).to_os_string());
    }
    names.sort();

    let file_flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let mut opened: Vec<(std::ffi::OsString, std::fs::File, std::fs::Metadata)> = Vec::new();
    for name in names {
        let shown = scripts_dir.join(&name);
        let fd = match openat(scripts_fd.as_fd(), &name, file_flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => continue,
            Err(Errno::LOOP) => bail!("{} is a symlink, which is not followed", shown.display()),
            Err(Errno::ISDIR) => continue,
            Err(Errno::NXIO) => bail!("{} is not a regular file", shown.display()),
            Err(error) => {
                return Err(std::io::Error::from(error))
                    .with_context(|| format!("{} cannot be read", shown.display()));
            }
        };
        let file = std::fs::File::from(fd);
        let metadata = file
            .metadata()
            .with_context(|| format!("{} cannot be read", shown.display()))?;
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
    read_opened_scripts(scripts_dir, opened)
}

/// On Windows, opens each directory and file with
/// `FILE_FLAG_OPEN_REPARSE_POINT` and rejects any handle carrying
/// `FILE_ATTRIBUTE_REPARSE_POINT` (symlinks / junctions).
#[cfg(windows)]
fn read_skill_directory(path: &std::path::Path) -> Result<(String, Vec<SkillAddScript>)> {
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};

    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

    let open_dir_no_reparse = |dir_path: &std::path::Path| -> Result<()> {
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(dir_path)
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    anyhow::anyhow!("{} is not a directory", dir_path.display())
                } else {
                    anyhow::Error::new(error)
                        .context(format!("{} cannot be read", dir_path.display()))
                }
            })?;
        let meta = handle
            .metadata()
            .with_context(|| format!("{} cannot be read", dir_path.display()))?;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            bail!("{} is a symlink, which is not followed", dir_path.display());
        }
        if !meta.is_dir() {
            bail!("{} is not a directory", dir_path.display());
        }
        Ok(())
    };

    open_dir_no_reparse(path)?;

    let document_path = path.join("SKILL.md");
    let mut doc_file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(&document_path)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!("{} has no SKILL.md", path.display())
            } else {
                anyhow::Error::new(error)
                    .context(format!("{} cannot be read", document_path.display()))
            }
        })?;
    let doc_meta = doc_file
        .metadata()
        .with_context(|| format!("{} cannot be read", document_path.display()))?;
    if (doc_meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        bail!(
            "{} is a symlink, which is not followed",
            document_path.display()
        );
    }
    if !doc_meta.is_file() {
        bail!("{} is not a regular file", document_path.display());
    }
    if doc_meta.len() > MAX_SKILL_DOCUMENT_BYTES {
        bail!(
            "{} is {} bytes; a skill document is at most {MAX_SKILL_DOCUMENT_BYTES} bytes",
            document_path.display(),
            doc_meta.len()
        );
    }
    let Some(doc_bytes) = read_within_limit(&mut doc_file, MAX_SKILL_DOCUMENT_BYTES)
        .with_context(|| format!("{} cannot be read", document_path.display()))?
    else {
        bail!(
            "{} holds more than {MAX_SKILL_DOCUMENT_BYTES} bytes; a skill document is at most \
             {MAX_SKILL_DOCUMENT_BYTES} bytes",
            document_path.display()
        );
    };
    let document = String::from_utf8(doc_bytes)
        .with_context(|| format!("{} is not readable text", document_path.display()))?;

    let scripts_dir = path.join("scripts");
    match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&scripts_dir)
    {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((document, Vec::new()));
        }
        Err(error) => {
            return Err(error).with_context(|| format!("{} cannot be read", scripts_dir.display()));
        }
        Ok(handle) => {
            let meta = handle
                .metadata()
                .with_context(|| format!("{} cannot be read", scripts_dir.display()))?;
            if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                bail!(
                    "{} is a symlink, which is not followed",
                    scripts_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!("{} is not a directory", scripts_dir.display());
            }
        }
    }

    let scripts = read_scripts_directory_windows(&scripts_dir)?;
    Ok((document, scripts))
}

#[cfg(windows)]
fn read_scripts_directory_windows(scripts_dir: &std::path::Path) -> Result<Vec<SkillAddScript>> {
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};

    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

    let handle = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(scripts_dir)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!("{} is not a directory", scripts_dir.display())
            } else {
                anyhow::Error::new(error)
                    .context(format!("{} cannot be read", scripts_dir.display()))
            }
        })?;
    let meta = handle
        .metadata()
        .with_context(|| format!("{} cannot be read", scripts_dir.display()))?;
    if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        bail!(
            "{} is a symlink, which is not followed",
            scripts_dir.display()
        );
    }
    if !meta.is_dir() {
        bail!("{} is not a directory", scripts_dir.display());
    }

    let mut names = Vec::new();
    for entry in std::fs::read_dir(scripts_dir)
        .with_context(|| format!("{} cannot be read", scripts_dir.display()))?
    {
        let entry = entry.with_context(|| format!("{} cannot be read", scripts_dir.display()))?;
        names.push(entry.file_name());
    }
    names.sort();

    let mut opened = Vec::new();
    for name in names {
        let shown = scripts_dir.join(&name);
        let file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(&shown)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("{} cannot be read", shown.display()));
            }
        };
        let meta = file
            .metadata()
            .with_context(|| format!("{} cannot be read", shown.display()))?;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            bail!("{} is a symlink, which is not followed", shown.display());
        }
        if meta.is_dir() {
            continue;
        }
        if !meta.is_file() {
            bail!("{} is not a regular file", shown.display());
        }
        opened.push((name, file, meta));
        if opened.len() > MAX_SKILL_SCRIPTS {
            bail!("a skill carries at most {MAX_SKILL_SCRIPTS} scripts");
        }
    }
    read_opened_scripts(scripts_dir, opened)
}

#[cfg(not(any(unix, windows)))]
fn read_skill_directory(_path: &std::path::Path) -> Result<(String, Vec<SkillAddScript>)> {
    bail!("adding a skill from a directory is not supported on this platform")
}

fn read_opened_scripts(
    scripts_dir: &std::path::Path,
    opened: Vec<(std::ffi::OsString, std::fs::File, std::fs::Metadata)>,
) -> Result<Vec<SkillAddScript>> {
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

/// Reads at most `limit` bytes from an opened file.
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
    use super::{
        MAX_SKILL_DOCUMENT_BYTES, MAX_SKILL_SCRIPT_BYTES, MAX_SKILL_SCRIPTS, SkillCommand,
        SkillDraftCommand, read_skill_directory, read_within_limit, skill_draft_lines,
    };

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
            } => assert_eq!(shown, bot_text),
            _ => panic!("skill add --bot did not parse"),
        }
        match parse(&["skill", "list"]) {
            Top::Skill {
                command:
                    SkillCommand::List {
                        bot: None,
                        json: false,
                    },
            } => {}
            _ => panic!("skill list did not parse"),
        }
        match parse(&[
            "skill",
            "show",
            skill_text.as_str(),
            "--script",
            "run.sh",
            "--json",
        ]) {
            Top::Skill {
                command:
                    SkillCommand::Show {
                        skill: shown,
                        script,
                        json: true,
                    },
            } => {
                assert_eq!(shown, skill_text);
                assert_eq!(script.as_deref(), Some("run.sh"));
            }
            _ => panic!("skill show did not parse"),
        }
        match parse(&[
            "skill",
            "update",
            skill_text.as_str(),
            "--description",
            "Updated",
            "--body",
            "New body",
        ]) {
            Top::Skill {
                command:
                    SkillCommand::Update {
                        skill: shown,
                        path: None,
                        description,
                        body,
                        body_file: None,
                        scripts_dir: None,
                        clear_scripts: false,
                        json: false,
                    },
            } => {
                assert_eq!(shown, skill_text);
                assert_eq!(description.as_deref(), Some("Updated"));
                assert_eq!(body.as_deref(), Some("New body"));
            }
            _ => panic!("skill update did not parse"),
        }
        match parse(&["skill", "remove", skill_text.as_str()]) {
            Top::Skill {
                command:
                    SkillCommand::Remove {
                        skill: shown,
                        yes: false,
                    },
            } => assert_eq!(shown, skill_text),
            _ => panic!("skill remove did not parse"),
        }
        assert!(Cli::try_parse_from(["neha", "skill", "add"]).is_err());
    }

    #[test]
    fn the_skill_draft_and_undo_commands_parse() {
        let draft = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let snapshot = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

        match parse(&["skill", "draft", "show", draft, "--json"]) {
            Top::Skill {
                command:
                    SkillCommand::Draft {
                        command:
                            SkillDraftCommand::Show {
                                draft: shown,
                                json: true,
                            },
                    },
            } => assert_eq!(shown, draft),
            _ => panic!("skill draft show did not parse"),
        }
        match parse(&[
            "skill",
            "draft",
            "confirm",
            draft,
            "--title",
            "Sort photos",
            "--description",
            "Sort a folder by date.",
        ]) {
            Top::Skill {
                command:
                    SkillCommand::Draft {
                        command:
                            SkillDraftCommand::Confirm {
                                draft: shown,
                                title,
                                description,
                                json: false,
                            },
                    },
            } => {
                assert_eq!(shown, draft);
                assert_eq!(title.as_deref(), Some("Sort photos"));
                assert_eq!(description.as_deref(), Some("Sort a folder by date."));
            }
            _ => panic!("skill draft confirm did not parse"),
        }
        match parse(&["skill", "draft", "confirm", draft]) {
            Top::Skill {
                command:
                    SkillCommand::Draft {
                        command:
                            SkillDraftCommand::Confirm {
                                title: None,
                                description: None,
                                ..
                            },
                    },
            } => {}
            _ => panic!("skill draft confirm without overrides did not parse"),
        }
        match parse(&["skill", "draft", "dismiss", draft]) {
            Top::Skill {
                command:
                    SkillCommand::Draft {
                        command:
                            SkillDraftCommand::Dismiss {
                                draft: shown,
                                json: false,
                            },
                    },
            } => assert_eq!(shown, draft),
            _ => panic!("skill draft dismiss did not parse"),
        }
        match parse(&["skill", "undo", snapshot]) {
            Top::Skill {
                command: SkillCommand::Undo { snapshot: shown },
            } => assert_eq!(shown, snapshot),
            _ => panic!("skill undo did not parse"),
        }
        assert!(Cli::try_parse_from(["neha", "skill", "draft"]).is_err());
        assert!(Cli::try_parse_from(["neha", "skill", "draft", "confirm"]).is_err());
    }

    #[test]
    fn skill_draft_show_renders_the_summary_reminders_and_commands() {
        use neha::record::{SkillLibrary, SkillSaveReason};
        use neha_space::commands::responses::{SkillDraftScriptView, SkillDraftView};

        let draft = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let view = SkillDraftView {
            draft: draft.to_owned(),
            name: "sort-raw-photos".to_owned(),
            title: "Sort RAW photos".to_owned(),
            description: "Sort a camera folder by date.".to_owned(),
            body: "Sort the folder.".to_owned(),
            summary_steps: vec![
                "Read the camera folder".to_owned(),
                "Move photos into date folders".to_owned(),
            ],
            scope: SkillLibrary::Space,
            scripts: vec![SkillDraftScriptView {
                name: "sort.py".to_owned(),
                content: "print('hi')".to_owned(),
            }],
            updated: true,
            reasons: vec![
                SkillSaveReason::Scripts,
                SkillSaveReason::ExternalContent,
                SkillSaveReason::Space,
            ],
        };
        let text = skill_draft_lines(&view).join("\n");
        let confirm = format!("Confirm with: neha skill draft confirm {draft}");
        let dismiss = format!("Dismiss with: neha skill draft dismiss {draft}");
        for expected in [
            "Title: Sort RAW photos",
            "Purpose: Sort a camera folder by date.",
            "  1. Read the camera folder",
            "  2. Move photos into date folders",
            "Saves to: the current Space.",
            "Updates an existing skill.",
            "Includes 1 script(s) (sort.py); you will still be asked before they run on your computer the first time.",
            "This task read external content; check the steps before saving.",
            "Sort the folder.",
            "Script sort.py:",
            "print('hi')",
            confirm.as_str(),
            dismiss.as_str(),
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
        for jargon in ["SKILL.md", "YAML", "frontmatter", "slug"] {
            assert!(
                !text.contains(jargon),
                "unexpected jargon {jargon:?} in:\n{text}"
            );
        }
    }

    #[test]
    fn skill_update_reuses_authoritative_yaml_frontmatter_parser() {
        let folded = neha_space::skills::parse(
            "---\nname: hello\ndescription: >-\n  Say \"hello\"\n  across lines.\n---\nRun it.\n",
        )
        .unwrap();
        assert_eq!(folded.description, "Say \"hello\" across lines.");
        assert_eq!(folded.body, "Run it.\n");

        let literal = neha_space::skills::parse(
            "---\nname: hello\ndescription: |\n  Line one.\n  Line two.\n---\nBody text.\n",
        )
        .unwrap();
        assert_eq!(literal.description, "Line one.\nLine two.");
        assert_eq!(literal.body, "Body text.\n");

        let quoted = neha_space::skills::parse(
            "---\nname: hello\ndescription: \"Say \\\"hello\\\"\\nnow.\"\n---\nRun it.\n",
        )
        .unwrap();
        assert_eq!(quoted.description, "Say \"hello\"\nnow.");
        assert_eq!(quoted.body, "Run it.\n");

        assert!(neha_space::skills::parse("no frontmatter").is_err());
    }

    #[test]
    #[cfg(any(unix, windows))]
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

    /// A skill directory with a `SKILL.md` and one script in `scripts/`.
    #[cfg(any(unix, windows))]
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

    #[test]
    #[cfg(unix)]
    fn a_script_that_is_not_a_regular_file_is_refused() {
        let directory = skill_directory();
        let fifo = directory.path().join("scripts").join("pipe.sh");
        let Ok(made) = std::process::Command::new("mkfifo").arg(&fifo).status() else {
            return;
        };
        assert!(made.success(), "mkfifo did not make a FIFO");

        let error = read_skill_directory(directory.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("is not a regular file"), "{error}");
    }

    #[test]
    #[cfg(any(unix, windows))]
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

    #[test]
    #[cfg(any(unix, windows))]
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

    #[test]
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

        let exact = directory.path().join("exact.sh");
        std::fs::write(&exact, "x".repeat(MAX_SKILL_SCRIPT_BYTES as usize)).unwrap();
        let mut file = std::fs::File::open(&exact).unwrap();
        let bytes = read_within_limit(&mut file, MAX_SKILL_SCRIPT_BYTES)
            .unwrap()
            .expect("a file at the limit is read");
        assert_eq!(bytes.len() as u64, MAX_SKILL_SCRIPT_BYTES);
    }

    #[test]
    #[cfg(any(unix, windows))]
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

    #[test]
    #[cfg(any(unix, windows))]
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
