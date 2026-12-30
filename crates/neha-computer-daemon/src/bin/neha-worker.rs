//! `neha-worker` runs one Hosted Computer and its Bots' CLI commands.
//!
//! The Worker image installs this binary as `/usr/local/bin/neha-worker` and
//! links `/usr/local/bin/neha` to it, so a Bot's scoped shell provides
//! `neha library list [--json]`, `neha file get <id>`, `neha file put <path> [--json]`,
//! `neha chat send --file <path>`, `neha page get <id>`, and
//! `neha page save --file <path> --title <title>` (one positional path is
//! accepted too), plus the read-only pull
//! commands `neha board read [--json] [--no-canvas]`,
//! `neha task list [--json]`, `neha task get <id> [--tail <n>] [--json]`, and
//! `neha thread list [--limit <n>] [--before-seq <seq>] [--json]` and
//! `neha thread read <id> [--tail <n>] [--before-seq <seq>] [--json]` (see
//! `specs/client/cli.md` for the scoped Bot shell boundary), plus
//! `neha guide [<name-or-reference>]`, which prints the read-only guides
//! compiled into this build. The same binary with no command, or with
//! `worker` / `computer worker`, runs the Computer channel daemon the
//! Supervisor starts. The Supervisor's archive transfer Jobs also run this
//! binary with `--internal-archive-pack` or `--internal-archive-unpack`; only
//! the `neha-worker` invocation name recognizes those flags, so a Bot's `neha`
//! link can never invoke them.
//!
//! The injected Worker image adds two more internal commands:
//! `--internal-install /opt/neha/bin [/opt/neha/source]` copies the
//! trusted Worker bundle into its read-only directory, and
//! `--internal-cleanup` empties `/workspace` for the Cleanup Job. That same
//! `neha-worker` gate protects them, and both commands work without a shell.
//! When the injected Worker is PID 1 it runs the egress guard and then hands
//! the process to the bundle's `tini`, which supervises the worker command.
//!
//! It links only `neha`, `reqwest`, and this crate's daemon and archive
//! modules; the argument surface is deliberately the Bot command contracts,
//! not a second copy of the full CLI.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context as _, Result, anyhow, bail};
use neha::guides;
use neha::id::Id;
use neha::seq::Seq;

#[cfg(target_os = "linux")]
use neha::worker_bin;
use neha_computer_daemon::archive;
use neha_computer_daemon::daemon;
use neha_computer_daemon::daemon::bot::BotSession;
use neha_computer_daemon::daemon::diag::{self, Mode};
use neha_computer_daemon::daemon::egress;

// The internal install and cleanup commands and the PID 1 hand-off only exist
// on the Linux Worker image; other hosts keep the daemon and Bot CLI surface.
#[cfg(target_os = "linux")]
#[path = "neha-worker/entry.rs"]
mod entry;

/// The stack the entry point runs on, matching the CLI's own headroom.
const COMMAND_STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() -> ExitCode {
    let command = match parse_command() {
        Ok(command) => command,
        Err(error) => {
            eprintln!("neha-worker: {error:#}");
            return ExitCode::FAILURE;
        }
    };
    if matches!(command, Command::Worker)
        && let Err(error) = enter_worker()
    {
        eprintln!("neha-worker: {error:#}");
        return ExitCode::FAILURE;
    }
    match std::thread::Builder::new()
        .name("main".to_owned())
        .stack_size(COMMAND_STACK_BYTES)
        .spawn(move || run(command))
    {
        Ok(handle) => match handle.join() {
            Ok(Ok(code)) => code,
            Ok(Err(error)) => {
                eprintln!("neha-worker: {error:#}");
                ExitCode::FAILURE
            }
            Err(panic) => std::panic::resume_unwind(panic),
        },
        Err(error) => {
            eprintln!("neha-worker: cannot start the entry point: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Runs the egress guard and, for an injected PID 1 Worker, the `tini` hand-off.
///
/// The guard runs on this thread before the daemon's large-stack thread starts:
/// Linux capabilities are per-thread, so a guard that ran on another thread
/// would leave this one holding them.
fn enter_worker() -> Result<()> {
    egress::enforce_from_env()?;
    #[cfg(target_os = "linux")]
    entry::start_init()?;
    Ok(())
}

/// What this invocation runs.
enum Command {
    /// The Computer channel daemon: the container's default entry point.
    Worker,
    /// Print the command list and exit without starting anything.
    Help,
    /// `neha guide [<name-or-reference>]`.
    Guide { name: Option<String> },
    /// `neha library list [--json]`.
    LibraryList { json: bool },
    /// `neha file get <id> [--out <path>]`.
    FileGet { file: Id, out: Option<PathBuf> },
    /// `neha file put [--json] <path>`.
    FilePut { path: PathBuf, json: bool },
    /// `neha audio transcribe <file> [--timestamps] [--language <code>] [--model <name>] [--json]`.
    AudioTranscribe {
        file: PathBuf,
        timestamps: bool,
        language: Option<String>,
        model: Option<String>,
        json: bool,
    },
    /// `neha chat send --file <path> [--chat <id>] [text]`.
    ChatSend {
        file: PathBuf,
        chat: Option<Id>,
        text: Option<String>,
    },
    /// `neha chat export [--out <path>]`.
    ChatExport { out: Option<PathBuf> },
    /// `neha page get <id> [--out <path>]`.
    PageGet { page: Id, out: Option<PathBuf> },
    /// `neha page save --file <path> --title <title> [--page <id>]`.
    PageSave {
        file: PathBuf,
        title: Option<String>,
        page: Option<Id>,
    },
    /// `neha board read [--json] [--no-canvas]`.
    BoardRead { json: bool, no_canvas: bool },
    /// `neha task list [--json]`.
    TaskList { json: bool },
    /// `neha task get <id> [--tail <n>] [--json]`.
    TaskGet { task: Id, tail: usize, json: bool },
    /// `neha thread list [--limit <n>] [--before-seq <seq>] [--json]`.
    ThreadList {
        limit: usize,
        before_seq: Option<Seq>,
        json: bool,
    },
    /// `neha thread read <id> [--tail <n>] [--before-seq <seq>] [--json]`.
    ThreadRead {
        thread: Id,
        tail: usize,
        before_seq: Option<Seq>,
        json: bool,
    },
    /// The Supervisor's internal `--internal-archive-pack` transfer Job.
    ArchivePack,
    /// The Supervisor's internal `--internal-archive-unpack` restore Job.
    ArchiveUnpack,
    /// The Supervisor's internal `--internal-install` bundle installer.
    #[cfg(target_os = "linux")]
    Install { source: &'static str },
    /// The Supervisor's internal `--internal-cleanup` Workspace Cleanup Job.
    #[cfg(target_os = "linux")]
    Cleanup,
}

fn run(command: Command) -> Result<ExitCode> {
    // The WebSocket channel and the Bot's HTTP client share one rustls
    // provider; install it once before either can open a TLS connection.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    match command {
        Command::Worker => {
            diag::init(Mode::Computer)?;
            worker()?;
        }
        Command::Help => {}
        Command::Guide { name } => {
            print!("{}", guide_text(name.as_deref())?);
        }
        Command::LibraryList { json } => {
            diag::init(Mode::Cli)?;
            block_on(async { BotSession::from_env()?.library_list(json).await })?;
        }
        Command::FileGet { file, out } => {
            diag::init(Mode::Cli)?;
            block_on(async { BotSession::from_env()?.file_get(file, out.as_deref()).await })?;
        }
        Command::FilePut { path, json } => {
            diag::init(Mode::Cli)?;
            block_on(async { BotSession::from_env()?.file_put(&path, json).await })?;
        }
        Command::AudioTranscribe {
            file,
            timestamps,
            language,
            model,
            json,
        } => {
            diag::init(Mode::Cli)?;
            block_on(async {
                BotSession::from_env()?
                    .audio_transcribe(
                        &file,
                        timestamps,
                        language.as_deref(),
                        model.as_deref(),
                        json,
                    )
                    .await
            })?;
        }
        Command::ChatSend { file, chat, text } => {
            diag::init(Mode::Cli)?;
            block_on(async {
                BotSession::from_env()?
                    .chat_send(&file, chat, text.as_deref())
                    .await
            })?;
        }
        Command::ChatExport { out } => {
            diag::init(Mode::Cli)?;
            block_on(async { BotSession::from_env()?.chat_export(out.as_deref()).await })?;
        }
        Command::PageGet { page, out } => {
            diag::init(Mode::Cli)?;
            block_on(async { BotSession::from_env()?.page_get(page, out.as_deref()).await })?;
        }
        Command::PageSave { file, title, page } => {
            diag::init(Mode::Cli)?;
            block_on(async {
                let saved = BotSession::from_env()?
                    .page_save(&file, title.as_deref(), page)
                    .await?;
                println!("Saved Page {} version {}.", saved.page, saved.version);
                if let Some(message) = saved.message {
                    println!("  card {message}");
                }
                Ok(())
            })?;
        }
        Command::BoardRead { json, no_canvas } => {
            diag::init(Mode::Cli)?;
            block_on(async { BotSession::from_env()?.board_read(!no_canvas, json).await })?;
        }
        Command::TaskList { json } => {
            diag::init(Mode::Cli)?;
            block_on(async { BotSession::from_env()?.task_list(json).await })?;
        }
        Command::TaskGet { task, tail, json } => {
            diag::init(Mode::Cli)?;
            block_on(async { BotSession::from_env()?.task_get(task, tail, json).await })?;
        }
        Command::ThreadList {
            limit,
            before_seq,
            json,
        } => {
            diag::init(Mode::Cli)?;
            block_on(async {
                BotSession::from_env()?
                    .thread_list(limit, before_seq, json)
                    .await
            })?;
        }
        Command::ThreadRead {
            thread,
            tail,
            before_seq,
            json,
        } => {
            diag::init(Mode::Cli)?;
            block_on(async {
                BotSession::from_env()?
                    .thread_read(thread, tail, before_seq, json)
                    .await
            })?;
        }
        Command::ArchivePack => return archive_pack(),
        Command::ArchiveUnpack => return archive_unpack(),
        #[cfg(target_os = "linux")]
        Command::Install { source } => entry::install(source)?,
        #[cfg(target_os = "linux")]
        Command::Cleanup => entry::cleanup_workspace()?,
    }
    Ok(ExitCode::SUCCESS)
}

/// Runs the internal pack command, mapping `archive_too_large` to its own
/// exit status after printing the recognizable error line.
fn archive_pack() -> Result<ExitCode> {
    match runtime()?.block_on(archive::pack_command()) {
        Ok(summary) => {
            println!(
                "archive-pack: {} bytes sha256 {}",
                summary.bytes, summary.sha256
            );
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => pack_failure(error).map(ExitCode::from),
    }
}

/// Maps one pack failure to its process status.
///
/// `archive_too_large` prints its recognizable line and gets its own status;
/// every other failure follows the usual error path (exit status 1).
fn pack_failure(error: archive::PackError) -> Result<u8> {
    match error {
        error @ archive::PackError::TooLarge { .. } => {
            eprintln!("neha-worker: {error}");
            Ok(archive::ARCHIVE_TOO_LARGE_EXIT_CODE)
        }
        archive::PackError::Failed(error) => Err(error),
        error @ archive::PackError::SparseFile { .. } => Err(anyhow::Error::new(error)),
    }
}

/// Runs the internal unpack command.
fn archive_unpack() -> Result<ExitCode> {
    let summary = block_on(archive::unpack_command())?;
    println!(
        "archive-unpack: {} bytes sha256 {}",
        summary.bytes, summary.sha256
    );
    Ok(ExitCode::SUCCESS)
}

/// Parses this invocation without running it.
fn parse_command() -> Result<Command> {
    let mut environment = std::env::args();
    let program = environment.next().unwrap_or_default();
    let args: Vec<String> = environment.collect();
    parse(program_name(&program), &args)
}

/// Runs one command future on the runtime the daemon and the Bot client need.
fn block_on<F, T>(future: F) -> Result<T>
where
    F: std::future::Future<Output = Result<T>>,
{
    runtime()?.block_on(future)
}

/// Builds the runtime the archive commands and the Bot client need.
fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("cannot start the Worker runtime")
}

/// Runs the Computer channel daemon on its own runtime.
fn worker() -> Result<()> {
    block_on(daemon::worker())
}

/// Parses the multicall command line.
///
/// The parser is hand-written because the binary links no argument library:
/// the Worker image needs the Bot CLI commands, and `neha-app` owns everything
/// else. `program` is the name the binary was invoked as: only the image's
/// `neha-worker` entry point starts the daemon (default, `worker`, or
/// `computer worker`) or runs internal archive transfer flags, while the
/// `/usr/local/bin/neha` symlink a Bot's shell runs only accepts Bot commands
/// and prints help with no arguments.
fn parse(program: &str, args: &[String]) -> Result<Command> {
    let Some(first) = args.first().map(String::as_str) else {
        // The image's ENTRYPOINT passes no argument to `neha-worker`; the
        // default there is the daemon. A Bot that runs `neha` with no command
        // gets the command list instead of silently starting the daemon.
        return if program == "neha-worker" {
            Ok(Command::Worker)
        } else {
            print_help();
            Ok(Command::Help)
        };
    };
    // The Supervisor's daemon commands and archive transfer Jobs call the
    // Worker binary as `neha-worker`. The Bot's `/usr/local/bin/neha` symlink
    // reaches the same parser, so the invocation name must be `neha-worker`
    // before daemon or archive entry points are recognized.
    if program == "neha-worker" {
        match first {
            #[cfg(target_os = "linux")]
            worker_bin::INSTALL => {
                let source = match &args[1..] {
                    [target] if target == worker_bin::MOUNT => "/bin",
                    [target, source]
                        if target == worker_bin::MOUNT && source == worker_bin::SOURCE =>
                    {
                        worker_bin::SOURCE
                    }
                    _ => bail!("expected --internal-install /opt/neha/bin [/opt/neha/source]"),
                };
                return Ok(Command::Install { source });
            }
            #[cfg(target_os = "linux")]
            worker_bin::CLEANUP if args.len() == 1 => return Ok(Command::Cleanup),
            "--internal-archive-pack" => {
                if args.len() != 1 {
                    bail!("`--internal-archive-pack` takes no arguments");
                }
                return Ok(Command::ArchivePack);
            }
            "--internal-archive-unpack" => {
                if args.len() != 1 {
                    bail!("`--internal-archive-unpack` takes no arguments");
                }
                return Ok(Command::ArchiveUnpack);
            }
            "worker" => {
                return match args.get(1).map(String::as_str) {
                    Some(word) if is_help_word(word) => {
                        print_help();
                        Ok(Command::Help)
                    }
                    Some(extra) => bail!("unexpected argument {extra:?}"),
                    None => Ok(Command::Worker),
                };
            }
            "computer" => {
                return match args.get(1).map(String::as_str) {
                    Some("worker") => match args.get(2).map(String::as_str) {
                        Some(word) if is_help_word(word) => {
                            print_help();
                            Ok(Command::Help)
                        }
                        Some(extra) => bail!("unexpected argument {extra:?}"),
                        None => Ok(Command::Worker),
                    },
                    Some(word) if is_help_word(word) => {
                        print_help();
                        Ok(Command::Help)
                    }
                    Some(other) => {
                        bail!(
                            "unknown computer command {other:?}; a Worker serves `computer worker`"
                        )
                    }
                    None => bail!("`computer` needs a command; a Worker serves `computer worker`"),
                };
            }
            _ => {}
        }
    }
    match first {
        "guide" => guide(&args[1..]),
        "library" => match args.get(1).map(String::as_str) {
            Some("list") => library_list(&args[2..]),
            Some(word) if is_help_word(word) => {
                print_library_help();
                Ok(Command::Help)
            }
            Some(other) => {
                bail!(
                    "unknown library command {other:?}; a Bot's shell runs `library list [--json]`"
                )
            }
            None => bail!("`library` needs a command; a Bot's shell runs `library list [--json]`"),
        },
        "file" => match args.get(1).map(String::as_str) {
            Some("get") => file_get(&args[2..]),
            Some("put") => file_put(&args[2..]),
            Some(word) if is_help_word(word) => {
                print_file_help();
                Ok(Command::Help)
            }
            Some(other) => bail!(
                "unknown file command {other:?}; a Bot's shell runs `file get <id>` or `file put <path>`"
            ),
            None => bail!(
                "`file` needs a command; a Bot's shell runs `file get <id>` or `file put <path>`"
            ),
        },
        "audio" => match args.get(1).map(String::as_str) {
            Some("transcribe") => audio_transcribe(&args[2..]),
            Some(word) if is_help_word(word) => {
                print_audio_help();
                Ok(Command::Help)
            }
            Some(other) => bail!(
                "unknown audio command {other:?}; a Bot's shell runs `audio transcribe <file>`"
            ),
            None => bail!("`audio` needs a command; a Bot's shell runs `audio transcribe <file>`"),
        },
        "chat" => match args.get(1).map(String::as_str) {
            Some("send") => chat_send(&args[2..]),
            Some("export") => chat_export(&args[2..]),
            Some(word) if is_help_word(word) => {
                print_chat_help();
                Ok(Command::Help)
            }
            Some(other) => bail!(
                "unknown chat command {other:?}; a Bot's shell runs `chat send --file <path>` or `chat export [--out <path>]`"
            ),
            None => bail!(
                "`chat` needs a command; a Bot's shell runs `chat send --file <path>` or `chat export [--out <path>]`"
            ),
        },
        "page" => match args.get(1).map(String::as_str) {
            Some("get" | "download") => page_get(&args[2..]),
            Some("save") => page_save(&args[2..]),
            Some(word) if is_help_word(word) => {
                print_page_help();
                Ok(Command::Help)
            }
            Some(other) => bail!(
                "unknown page command {other:?}; a Bot's shell runs `page get <id>` or `page save --file <path> --title <title>`"
            ),
            None => bail!(
                "`page` needs a command; a Bot's shell runs `page get <id>` or `page save --file <path> --title <title>`"
            ),
        },
        "board" => match args.get(1).map(String::as_str) {
            Some("read") => board_read(&args[2..]),
            Some(word) if is_help_word(word) => {
                print_board_help();
                Ok(Command::Help)
            }
            Some(other) => {
                bail!("unknown board command {other:?}; a Bot's shell runs `board read`")
            }
            None => bail!("`board` needs a command; a Bot's shell runs `board read`"),
        },
        "task" => match args.get(1).map(String::as_str) {
            Some("list") => task_list(&args[2..]),
            Some("get") => task_get(&args[2..]),
            Some(word) if is_help_word(word) => {
                print_task_help();
                Ok(Command::Help)
            }
            Some(other) => bail!(
                "unknown task command {other:?}; a Bot's shell runs `task list` or `task get <id>`"
            ),
            None => {
                bail!("`task` needs a command; a Bot's shell runs `task list` or `task get <id>`")
            }
        },
        "thread" => match args.get(1).map(String::as_str) {
            Some("list") => thread_list(&args[2..]),
            Some("read") => thread_read(&args[2..]),
            Some(word) if is_help_word(word) => {
                print_thread_help();
                Ok(Command::Help)
            }
            Some(other) => {
                bail!(
                    "unknown thread command {other:?}; a Bot's shell runs `thread list` or `thread read <id>`"
                )
            }
            None => {
                bail!(
                    "`thread` needs a command; a Bot's shell runs `thread list` or `thread read <id>`"
                )
            }
        },
        "help" | "--help" | "-h" => {
            print_help();
            Ok(Command::Help)
        }
        "version" | "--version" | "-V" => {
            println!("neha-worker {}", env!("CARGO_PKG_VERSION"));
            Ok(Command::Help)
        }
        other => bail!(
            "unknown command {other:?}; neha-worker runs the Worker daemon or a Bot's `guide`, `library list`, `file get`, `file put`, `audio transcribe`, `chat send --file`, `chat export`, `page get`, `page save`, `board read`, `task list`, `task get`, `thread list`, and `thread read`"
        ),
    }
}

/// Parses `guide [<name-or-reference>]`.
fn guide(args: &[String]) -> Result<Command> {
    if wants_help(args) || args.first().map(String::as_str).is_some_and(is_help_word) {
        print_guide_help();
        return Ok(Command::Help);
    }
    let mut name = None;
    let mut options = true;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if options && arg == "--" {
            options = false;
        } else if options && arg.starts_with('-') {
            bail!("unknown option {arg} for `guide`");
        } else if name.is_none() {
            name = Some(arg.clone());
        } else {
            bail!("unexpected argument {arg:?} for `guide`");
        }
        index += 1;
    }
    if let Some(name) = name.as_deref() {
        find_topic(name)?;
    }
    Ok(Command::Guide { name })
}

/// Resolves the guide or reference with this exact name.
fn find_topic(name: &str) -> Result<guides::GuideTopic> {
    guides::find_topic(name).ok_or_else(|| {
        anyhow!(
            "unknown guide or reference {name:?}; use one of: {}",
            guides::topic_names().join(", ")
        )
    })
}

/// The text `neha guide` prints: the index, or one guide or reference.
fn guide_text(name: Option<&str>) -> Result<String> {
    let Some(name) = name else {
        return Ok(guides::index_text());
    };
    Ok(guides::topic_text(find_topic(name)?))
}

/// Parses `library list [--json]`.
fn library_list(args: &[String]) -> Result<Command> {
    if wants_help(args) {
        print_library_help();
        return Ok(Command::Help);
    }
    let mut json = false;
    for arg in args {
        if arg == "--json" {
            json = true;
        } else {
            bail!("unexpected argument {arg:?} for `library list`");
        }
    }
    Ok(Command::LibraryList { json })
}

/// Parses `page get <id> [--out <path>]`.
fn page_get(args: &[String]) -> Result<Command> {
    if wants_help(args) {
        print_page_help();
        return Ok(Command::Help);
    }
    let mut page = None;
    let mut out = None;
    let mut options = true;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if options && arg == "--" {
            options = false;
        } else if options && arg.starts_with("--") {
            let Some((name, inline)) = long_flag(arg) else {
                bail!("unknown option {arg:?} for `page get`");
            };
            match name {
                "out" => out = Some(PathBuf::from(take_value(args, &mut index, inline, "out")?)),
                _ => bail!("unknown option `--{name}` for `page get`"),
            }
        } else if options && arg.starts_with('-') {
            bail!("unknown option {arg} for `page get`");
        } else if page.is_none() {
            page = Some(parse_id(arg, "Page")?);
        } else {
            bail!("unexpected argument {arg:?} for `page get`");
        }
        index += 1;
    }
    let page = page.context("`page get` needs a Page id")?;
    Ok(Command::PageGet { page, out })
}

/// Parses `file get <id> [--out <path>]`.
fn file_get(args: &[String]) -> Result<Command> {
    if wants_help(args) {
        print_file_help();
        return Ok(Command::Help);
    }
    let mut file = None;
    let mut out = None;
    let mut options = true;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if options && arg == "--" {
            options = false;
        } else if options && arg.starts_with("--") {
            let Some((name, inline)) = long_flag(arg) else {
                bail!("unknown option {arg:?} for `file get`");
            };
            match name {
                "out" => out = Some(PathBuf::from(take_value(args, &mut index, inline, "out")?)),
                _ => bail!("unknown option --{name} for `file get`"),
            }
        } else if options && arg.starts_with('-') {
            bail!("unknown option {arg} for `file get`");
        } else if file.is_none() {
            file = Some(parse_id(arg, "File")?);
        } else {
            bail!("unknown argument {arg:?} for `file get`");
        }
        index += 1;
    }
    Ok(Command::FileGet {
        file: file.context("`file get` needs a File id")?,
        out,
    })
}

/// Parses `file put [--json] <path>`.
///
/// `--json` goes before or after the path; every other option is refused.
fn file_put(args: &[String]) -> Result<Command> {
    if wants_help(args) {
        print_file_help();
        return Ok(Command::Help);
    }
    let mut path = None;
    let mut json = false;
    let mut options = true;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if options && arg == "--" {
            options = false;
        } else if options && arg.starts_with("--") {
            let Some((name, inline)) = long_flag(arg) else {
                bail!("unknown option {arg:?} for `file put`");
            };
            match name {
                "json" if inline.is_none() => {
                    if json {
                        bail!("`--json` cannot be used more than once for `file put`");
                    }
                    json = true;
                }
                _ => bail!("unknown option `--{name}` for `file put`"),
            }
        } else if options && arg.starts_with('-') && arg.len() > 1 {
            bail!("unknown option {arg} for `file put`");
        } else if path.is_none() {
            path = Some(PathBuf::from(arg));
        } else {
            bail!("unknown argument {arg:?} for `file put`");
        }
        index += 1;
    }
    Ok(Command::FilePut {
        path: path.context("`file put` needs the path of a file to upload")?,
        json,
    })
}

/// Parses `chat send --file <path> [--chat <id>] [text]`.
fn chat_send(args: &[String]) -> Result<Command> {
    if wants_help(args) {
        print_chat_help();
        return Ok(Command::Help);
    }
    let mut file = None;
    let mut chat = None;
    let mut text = None;
    let mut options = true;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if options && arg == "--" {
            options = false;
        } else if options && arg.starts_with("--") {
            let Some((name, inline)) = long_flag(arg) else {
                bail!("unknown option {arg:?} for `chat send`");
            };
            match name {
                "file" => {
                    file = Some(PathBuf::from(take_value(args, &mut index, inline, "file")?));
                }
                "chat" => {
                    chat = Some(parse_id(
                        &take_value(args, &mut index, inline, "chat")?,
                        "Chat",
                    )?)
                }
                _ => bail!("unknown option --{name} for `chat send`"),
            }
        } else if options && arg.starts_with('-') {
            bail!("unknown option {arg} for `chat send`");
        } else if text.is_none() {
            text = Some(arg.clone());
        } else {
            bail!("unknown argument {arg:?} for `chat send`");
        }
        index += 1;
    }
    Ok(Command::ChatSend {
        file: file.context("a Bot's shell sends a File with `chat send --file <path>`")?,
        chat,
        text,
    })
}

/// Parses `chat export [--out <path>]`.
fn chat_export(args: &[String]) -> Result<Command> {
    if wants_help(args) {
        print_chat_help();
        return Ok(Command::Help);
    }
    let mut out = None;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if arg.starts_with("--") {
            let Some((name, inline)) = long_flag(arg) else {
                bail!("unknown option {arg:?} for `chat export`");
            };
            match name {
                "out" => {
                    out = Some(PathBuf::from(take_value(args, &mut index, inline, "out")?));
                }
                other => bail!("unknown option --{other} for `chat export`"),
            }
        } else {
            bail!("unexpected argument {arg:?} for `chat export`");
        }
        index += 1;
    }
    Ok(Command::ChatExport { out })
}

/// Parses `page save --file <path> --title <title> [--page <id>]`.
///
/// The file is accepted as `--file` (the documented Bot contract) and as one
/// positional argument (the shape `neha page save` has always understood), so
/// an existing Bot command line keeps working either way.
fn page_save(args: &[String]) -> Result<Command> {
    if wants_help(args) {
        print_page_help();
        return Ok(Command::Help);
    }
    let mut file = None;
    let mut title = None;
    let mut page = None;
    let mut options = true;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if options && arg == "--" {
            options = false;
        } else if options && arg.starts_with("--") {
            let Some((name, inline)) = long_flag(arg) else {
                bail!("unknown option {arg:?} for `page save`");
            };
            match name {
                "file" => {
                    if file.is_some() {
                        bail!(
                            "`page save` names the HTML file once: `--file <path>` or one positional path"
                        );
                    }
                    file = Some(PathBuf::from(take_value(args, &mut index, inline, "file")?));
                }
                "title" => {
                    title = Some(take_value(args, &mut index, inline, "title")?);
                }
                "page" => {
                    page = Some(parse_id(
                        &take_value(args, &mut index, inline, "page")?,
                        "Page",
                    )?);
                }
                _ => bail!("unknown option --{name} for `page save`"),
            }
        } else if options && arg.starts_with('-') {
            bail!("unknown option {arg} for `page save`");
        } else if file.is_none() {
            file = Some(PathBuf::from(arg));
        } else {
            bail!("`page save` names the HTML file once: `--file <path>` or one positional path");
        }
        index += 1;
    }
    let file = file.context("`page save` needs `--file <path>` (or one positional path)")?;
    if page.is_none() && title.is_none() {
        bail!("a new Page needs --title");
    }
    Ok(Command::PageSave { file, title, page })
}

/// Parses `board read [--json] [--no-canvas]`.
fn board_read(args: &[String]) -> Result<Command> {
    if wants_help(args) {
        print_board_help();
        return Ok(Command::Help);
    }
    let mut json = false;
    let mut no_canvas = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "--no-canvas" => no_canvas = true,
            other => bail!("unexpected argument {other:?} for `board read`"),
        }
    }
    Ok(Command::BoardRead { json, no_canvas })
}

/// Parses `task list [--json]`.
fn task_list(args: &[String]) -> Result<Command> {
    if wants_help(args) {
        print_task_help();
        return Ok(Command::Help);
    }
    let mut json = false;
    for arg in args {
        if arg == "--json" {
            json = true;
        } else if matches!(arg.as_str(), "--group" | "--board")
            || arg.starts_with("--group=")
            || arg.starts_with("--board=")
        {
            bail!(
                "a Bot's shell reads only its own Container; omit --group and --board, or use the Bot's built-in task_list or group_read tool in a 1:1 Chat"
            );
        } else {
            bail!("unexpected argument {arg:?} for `task list`");
        }
    }
    Ok(Command::TaskList { json })
}

/// Parses `task get <id> [--tail <n>] [--json]`.
fn task_get(args: &[String]) -> Result<Command> {
    if wants_help(args) {
        print_task_help();
        return Ok(Command::Help);
    }
    let (task, tail, _before_seq, json) = read_by_id(args, "task get", "Task", false)?;
    Ok(Command::TaskGet { task, tail, json })
}

/// Parses `thread read <id> [--tail <n>] [--before-seq <seq>] [--json]`.
fn thread_read(args: &[String]) -> Result<Command> {
    if wants_help(args) {
        print_thread_help();
        return Ok(Command::Help);
    }
    let (thread, tail, before_seq, json) = read_by_id(args, "thread read", "Thread", true)?;
    Ok(Command::ThreadRead {
        thread,
        tail,
        before_seq,
        json,
    })
}

/// Parses `thread list [--limit <n>] [--before-seq <seq>] [--json]`.
fn thread_list(args: &[String]) -> Result<Command> {
    if wants_help(args) {
        print_thread_help();
        return Ok(Command::Help);
    }
    let mut limit = 20usize;
    let mut before_seq = None;
    let mut json = false;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if arg == "--" {
            bail!("unexpected argument {arg:?} for `thread list`");
        }
        if let Some((name, inline)) = long_flag(arg) {
            match name {
                "limit" => {
                    let value = take_value(args, &mut index, inline, "limit")?;
                    limit = value
                        .parse::<usize>()
                        .with_context(|| format!("--limit needs a number, not {value:?}"))?
                        .clamp(1, 100);
                }
                "before-seq" => {
                    let value = take_value(args, &mut index, inline, "before-seq")?;
                    before_seq = Some(value.parse::<Seq>().with_context(|| {
                        format!("--before-seq needs a sequence number, not {value:?}")
                    })?);
                }
                "json" if inline.is_none() => json = true,
                "group" | "board" => bail!(
                    "a Bot's shell reads only its own Container; omit --group and --board, or use the Bot's built-in group_read tool in a 1:1 Chat"
                ),
                _ => bail!("unknown option `--{name}` for `thread list`"),
            }
        } else if arg.starts_with('-') {
            bail!("unknown option {arg} for `thread list`");
        } else {
            bail!(
                "a Bot's shell reads only its own Container; omit --group and --board, or use the Bot's built-in group_read tool in a 1:1 Chat"
            );
        }
        index += 1;
    }
    Ok(Command::ThreadList {
        limit,
        before_seq,
        json,
    })
}

/// Parses `audio transcribe <file> [--timestamps] [--language <code>] [--model <name>] [--json]`.
fn audio_transcribe(args: &[String]) -> Result<Command> {
    if wants_help(args) {
        print_audio_help();
        return Ok(Command::Help);
    }
    let mut file = None;
    let mut timestamps = false;
    let mut language = None;
    let mut model = None;
    let mut json = false;
    let mut options = true;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if options && arg == "--" {
            options = false;
        } else if options && arg.starts_with("--") {
            let Some((name, inline)) = long_flag(arg) else {
                bail!("unknown option {arg:?} for `audio transcribe`");
            };
            match name {
                "timestamps" => {
                    if inline.is_some() {
                        bail!("--timestamps takes no value");
                    }
                    timestamps = true;
                }
                "json" => {
                    if inline.is_some() {
                        bail!("--json takes no value");
                    }
                    json = true;
                }
                "language" => {
                    language = Some(take_value(args, &mut index, inline, "language")?);
                }
                "model" => {
                    model = Some(take_value(args, &mut index, inline, "model")?);
                }
                other => bail!("unknown option --{other} for `audio transcribe`"),
            }
        } else if options && arg.starts_with('-') {
            bail!("unknown option {arg:?} for `audio transcribe`");
        } else if file.is_none() {
            file = Some(PathBuf::from(arg));
        } else {
            bail!("unexpected argument {arg:?} for `audio transcribe`");
        }
        index += 1;
    }
    let file = file.context("`audio transcribe` needs a file path")?;
    Ok(Command::AudioTranscribe {
        file,
        timestamps,
        language,
        model,
        json,
    })
}

/// Parses the `<id> [--tail <n>] [--json]` shape `task get` and `thread read`
/// share; a Thread read also takes the `--before-seq <seq>` cursor.
fn read_by_id(
    args: &[String],
    command: &str,
    kind: &str,
    before_seq_allowed: bool,
) -> Result<(Id, usize, Option<Seq>, bool)> {
    let mut id = None;
    let mut tail = 20;
    let mut before_seq = None;
    let mut json = false;
    let mut options = true;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if options && arg == "--" {
            options = false;
        } else if options && arg.starts_with("--") {
            let Some((name, inline)) = long_flag(arg) else {
                bail!("unknown option {arg:?} for `{command}`");
            };
            match name {
                "tail" => {
                    let value = take_value(args, &mut index, inline, "tail")?;
                    tail = value
                        .parse::<usize>()
                        .with_context(|| format!("--tail needs a number, not {value:?}"))?
                        .clamp(1, 100);
                }
                "before-seq" if before_seq_allowed => {
                    let value = take_value(args, &mut index, inline, "before-seq")?;
                    before_seq = Some(value.parse::<Seq>().with_context(|| {
                        format!("--before-seq needs a sequence number, not {value:?}")
                    })?);
                }
                "json" if inline.is_none() => json = true,
                _ => bail!("unknown option `--{name}` for `{command}`"),
            }
        } else if options && arg.starts_with('-') {
            bail!("unknown option {arg} for `{command}`");
        } else if id.is_none() {
            id = Some(parse_id(arg, kind)?);
        } else {
            bail!("unexpected argument {arg:?} for `{command}`");
        }
        index += 1;
    }
    Ok((
        id.with_context(|| format!("`{command}` needs a {kind} id"))?,
        tail,
        before_seq,
        json,
    ))
}

/// Splits a `--name` or `--name=value` argument into its name and inline value.
fn long_flag(arg: &str) -> Option<(&str, Option<&str>)> {
    let rest = arg.strip_prefix("--")?;
    if rest.is_empty() {
        return None;
    }
    Some(match rest.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (rest, None),
    })
}

/// Returns the file name this process was invoked as, without `.exe`.
///
/// The Worker image installs the binary as `neha-worker` and links `neha` to
/// it, so the invocation name decides whether a bare command is the container
/// entry point or a Bot's CLI.
fn program_name(argv0: &str) -> &str {
    let name = std::path::Path::new(argv0)
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or(argv0);
    name.strip_suffix(".exe").unwrap_or(name)
}

/// Returns whether a subcommand was asked for its own help.
///
/// The scan stops at `--`: everything after it is a positional value, so
/// `chat send --file=x -- --help` sends the literal caption `--help`.
fn wants_help(args: &[String]) -> bool {
    args.iter()
        .take_while(|arg| arg.as_str() != "--")
        .any(|arg| arg == "--help" || arg == "-h")
}

/// Returns whether one word in a no-argument position asks for help.
///
/// `help` is accepted here and not inside a command that takes text, so a Bot
/// can still send the Message `help` with `chat send --file <path> help`.
fn is_help_word(word: &str) -> bool {
    matches!(word, "help" | "--help" | "-h")
}

/// Reads one option's value, either inline (`--name=value`) or the next word.
fn take_value(
    args: &[String],
    index: &mut usize,
    inline: Option<&str>,
    name: &str,
) -> Result<String> {
    let value = match inline {
        Some(value) => value.to_owned(),
        None => {
            *index += 1;
            args.get(*index)
                .with_context(|| format!("--{name} needs a value"))?
                .clone()
        }
    };
    if value.is_empty() {
        bail!("--{name} needs a value");
    }
    Ok(value)
}

/// Parses one identifier, naming the kind a person just typed.
fn parse_id(value: &str, kind: &str) -> Result<Id> {
    value
        .parse::<Id>()
        .with_context(|| format!("{value:?} is not a {kind} id"))
}

/// Prints the `library` command's syntax.
fn print_library_help() {
    println!("neha library list [--json]");
    println!();
    println!("  --json  print the Library response as JSON");
}

/// Prints the `guide` command's syntax.
fn print_guide_help() {
    println!("neha guide [<name-or-reference>]");
    println!();
    println!(
        "  <name-or-reference>  print the built-in guide or one reference; omit it to list them:"
    );
    for guide in guides::GUIDES {
        println!("          {}  {}", guide.name, guide.description);
        for reference in guide.references {
            println!("            {}: {}", reference.name, reference.description);
        }
    }
    println!();
    println!("  The guide is compiled into this build, so reading it contacts no Space.");
}

/// Prints the `audio` command's syntax.
fn print_audio_help() {
    println!(
        "neha audio transcribe <file> [--timestamps] [--language <code>] [--model <name>] [--json]"
    );
    println!();
    println!("  <file>             local audio file to transcribe (at most 25 MiB)");
    println!("  --timestamps       request segment-level start/end timestamps when supported");
    println!("  --language CODE    optional ISO-639 language hint (e.g. en, zh)");
    println!("  --model NAME       optional speech-to-text Model name override");
    println!("  --json             print the structured transcription response as JSON");
}

/// Prints the `file` command's syntax.
fn print_file_help() {
    println!("neha file get <id> [--out <path>]");
    println!("neha file put [--json] <path>");
    println!();
    println!("  <id>        the File to download into the Bot's directory");
    println!("  --out PATH  write here (`-` for stdout) instead of $HOME/<name>");
    println!("  <path>      the file to upload into the Chat without a Message;");
    println!("              prints its id, name, media type, and size");
    println!("  --json      print the uploaded File record as JSON");
}

/// Prints the `chat` command's syntax.
fn print_chat_help() {
    println!("neha chat send --file <path> [--chat <id>] [text]");
    println!("neha chat export [--out <path>]");
    println!();
    println!("  --file PATH  the File in the Bot's directory to send");
    println!("  --chat ID    the Chat the token is bound to (optional)");
    println!("  text         an optional Message body");
    println!("  --out PATH   destination Markdown file for `chat export` (stdout when omitted)");
}

/// Prints the `page` command's syntax.
fn print_page_help() {
    println!("neha page get <id> [--out <path>]");
    println!("neha page save --file <path> --title <title> [--page <id>]");
    println!();
    println!("  <id>          the Page to download into the Bot's directory");
    println!("  --out PATH    write here (`-` for stdout) instead of $HOME/<id>.html");
    println!("  --file PATH   the HTML file to save (or pass the one positional PATH)");
    println!("  --title TITLE the title a new Page receives");
    println!("  --page ID     append a version to this Page instead");
}

/// Prints the `board` command's syntax.
fn print_board_help() {
    println!("neha board read [--json] [--no-canvas]");
    println!();
    println!("  --json       print the answer as JSON");
    println!("  --no-canvas  leave the Canvas body out");
}

/// Prints the `task` command's syntax.
fn print_task_help() {
    println!("neha task list [--json]");
    println!("neha task get <id> [--tail <n>] [--json]");
    println!();
    println!("  <id>       the Task to read with its Thread tail");
    println!("  --tail N   how many Thread Messages to read (default 20, at most 100)");
    println!("  --json     print the answer as JSON");
}

/// Prints the `thread` command's syntax.
fn print_thread_help() {
    println!("neha thread list [--limit <n>] [--before-seq <seq>] [--json]");
    println!("neha thread read <id> [--tail <n>] [--before-seq <seq>] [--json]");
    println!();
    println!("  --limit N         how many Threads to list (default 20, at most 100)");
    println!("  <id>              the Thread to read");
    println!("  --tail N          how many Messages to read (default 20, at most 100)");
    println!("  --before-seq SEQ  read Messages before this sequence number instead");
    println!("  --json            print the answer as JSON");
}

/// Prints the commands the Worker image exposes.
fn print_help() {
    println!("neha-worker — a Hosted Computer's daemon and its Bot CLI");
    println!();
    println!("  neha-worker                    run the Computer worker daemon");
    println!("  neha-worker worker             run the Computer worker daemon");
    println!("  neha-worker computer worker    run the Computer worker daemon");
    for line in neha_computer_daemon::daemon::bot::BOT_CLI_SYNTAX_LINES {
        println!("  {line}");
    }
    println!();
    println!("  Every command accepts `--help` for its own syntax.");
}

#[cfg(test)]
mod tests {
    use super::{Command, guide_text, pack_failure, page_save, parse};
    use neha_computer_daemon::archive;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn the_entry_point_defaults_to_the_worker_daemon() {
        assert!(matches!(
            parse("neha-worker", &[]).unwrap(),
            Command::Worker
        ));
        assert!(matches!(
            parse("neha-worker", &args("worker")).unwrap(),
            Command::Worker
        ));
        assert!(matches!(
            parse("neha-worker", &args("computer worker")).unwrap(),
            Command::Worker
        ));
    }

    #[test]
    fn the_archive_transfer_flags_belong_only_to_the_worker_entry_point() {
        assert!(matches!(
            parse("neha-worker", &args("--internal-archive-pack")).unwrap(),
            Command::ArchivePack
        ));
        assert!(matches!(
            parse("neha-worker", &args("--internal-archive-unpack")).unwrap(),
            Command::ArchiveUnpack
        ));
        // The Bot's `neha` link is a CLI: the internal flags stay unknown there.
        for line in ["--internal-archive-pack", "--internal-archive-unpack"] {
            let error = parse("neha", &args(line)).err().expect("a CLI refusal");
            assert!(
                error.to_string().contains("unknown command"),
                "{line}: {error}"
            );
        }
        // The worker entry point accepts either flag only on its own.
        for line in [
            "--internal-archive-pack extra",
            "--internal-archive-unpack --internal-archive-pack",
            "worker --internal-archive-pack",
        ] {
            assert!(
                parse("neha-worker", &args(line)).is_err(),
                "{line} was accepted"
            );
        }
        // The normal daemon entry is unchanged.
        assert!(matches!(
            parse("neha-worker", &[]).unwrap(),
            Command::Worker
        ));
        assert!(matches!(parse("neha", &[]).unwrap(), Command::Help));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_the_worker_can_install_or_clean_up_at_fixed_paths() {
        for line in [
            "--internal-install /opt/neha/bin",
            "--internal-install /opt/neha/bin /opt/neha/source",
            "--internal-cleanup",
        ] {
            assert!(parse("neha-worker", &args(line)).is_ok(), "{line}");
            assert!(parse("neha", &args(line)).is_err(), "{line}");
        }
        for line in [
            "--internal-install /other",
            "--internal-install /opt/neha/bin /workspace",
            "--internal-cleanup /other",
        ] {
            assert!(parse("neha-worker", &args(line)).is_err(), "{line}");
        }
    }

    #[test]
    fn the_size_limit_has_its_own_status_and_other_pack_failures_stay_errors() {
        assert_eq!(
            pack_failure(archive::PackError::TooLarge {
                bytes: 10,
                limit: 9
            })
            .unwrap(),
            archive::ARCHIVE_TOO_LARGE_EXIT_CODE
        );
        let sparse = pack_failure(archive::PackError::SparseFile {
            path: std::path::PathBuf::from("blob.bin"),
        })
        .expect_err("a sparse-file failure");
        assert!(
            sparse.to_string().contains("archive_sparse_unsupported"),
            "{sparse}"
        );
        let failed = pack_failure(archive::PackError::Failed(anyhow::anyhow!("boom")))
            .expect_err("a generic failure");
        assert_eq!(failed.to_string(), "boom");
    }

    #[test]
    fn the_neha_alias_does_not_default_to_or_accept_the_worker_daemon() {
        // The `/usr/local/bin/neha` link is a Bot's CLI: with no command it
        // prints the command list instead of entering the daemon.
        assert!(matches!(parse("neha", &[]).unwrap(), Command::Help));
        // Daemon entry points are gated to `neha-worker` and refused via `neha`.
        for (prog, line) in [
            ("neha", "worker"),
            ("neha", "worker --help"),
            ("neha", "computer"),
            ("neha", "computer --help"),
            ("neha", "computer worker"),
            ("neha.exe", "computer worker"),
        ] {
            let error = parse(prog, &args(line))
                .err()
                .expect("`neha` link must refuse daemon commands");
            assert!(
                error.to_string().contains("unknown command"),
                "{prog} {line}: {error}"
            );
        }
        // Invoking via `neha-worker` still enters the daemon.
        assert!(matches!(
            parse("neha-worker", &args("worker")).unwrap(),
            Command::Worker
        ));
        assert!(matches!(
            parse("neha-worker", &args("computer worker")).unwrap(),
            Command::Worker
        ));
    }

    #[test]
    fn help_and_version_exit_without_starting_the_daemon() {
        for line in ["help", "--help", "-h", "--version"] {
            assert!(
                matches!(parse("neha-worker", &args(line)).unwrap(), Command::Help),
                "{line}"
            );
        }
        for line in [
            "worker --help",
            "worker help",
            "computer --help",
            "computer help",
            "computer worker --help",
            "computer worker help",
            "file --help",
            "file get --help",
            "file put --help",
            "chat --help",
            "chat send --help",
            "page --help",
            "page save --help",
            "guide --help",
            "guide help",
        ] {
            assert!(
                matches!(parse("neha-worker", &args(line)).unwrap(), Command::Help),
                "{line}"
            );
        }
    }

    #[test]
    fn a_bot_guide_command_takes_an_optional_guide_or_reference() {
        assert!(matches!(
            parse("neha-worker", &args("guide")).unwrap(),
            Command::Guide { name: None }
        ));
        for accepted in ["neha:doc", "computers", "collaboration", "primary-bot"] {
            let Command::Guide { name } =
                parse("neha-worker", &args(&format!("guide {accepted}"))).unwrap()
            else {
                panic!("a guide or reference name");
            };
            assert_eq!(name.as_deref(), Some(accepted));
        }

        for line in [
            "guide neha:missing",
            "guide missing",
            "guide one two",
            "guide --unknown",
        ] {
            assert!(parse("neha-worker", &args(line)).is_err(), "{line}");
        }
        // The refusal names the guide and every reference the shell may ask for.
        let error = parse("neha-worker", &args("guide neha:missing"))
            .err()
            .expect("an unknown guide");
        let text = error.to_string();
        assert!(text.contains(neha::guides::DOC.name), "{error}");
        for reference in neha::guides::DOC.references {
            assert!(text.contains(reference.name), "{error}");
        }
    }

    #[test]
    fn a_bot_guide_prints_the_index_and_each_embedded_body() {
        let index = guide_text(None).unwrap();
        assert_eq!(index, neha::guides::index_text());
        let lines: Vec<&str> = index.lines().collect();
        assert_eq!(lines.len(), 1 + neha::guides::DOC.references.len() + 1);
        assert_eq!(
            lines[0],
            format!(
                "{} — {}",
                neha::guides::DOC.name,
                neha::guides::DOC.description
            )
        );
        for (line, reference) in lines[1..].iter().zip(neha::guides::DOC.references) {
            assert_eq!(
                *line,
                format!("  {}: {}", reference.name, reference.description)
            );
        }
        assert!(lines.last().unwrap().contains("neha guide"), "{index}");

        let guide = guide_text(Some("neha:doc")).unwrap();
        assert!(guide.starts_with(neha::guides::DOC.body));
        for reference in neha::guides::DOC.references {
            assert!(
                guide.contains(&format!(
                    "- {}: {}\n",
                    reference.name, reference.description
                )),
                "{} is listed",
                reference.name
            );
        }
        for reference in neha::guides::DOC.references {
            let text = guide_text(Some(reference.name)).unwrap();
            assert!(
                text.starts_with(reference.body),
                "{} keeps its body",
                reference.name
            );
            assert_eq!(
                text.len(),
                reference.body.len() + usize::from(!reference.body.ends_with('\n')),
                "{} gains at most its newline",
                reference.name
            );
        }
        assert!(guide_text(Some("neha:missing")).is_err());
    }

    #[test]
    fn a_bot_chat_send_accepts_long_options_with_and_without_equals() {
        let file_id = neha::id::Id::new();
        for line in [
            format!("chat send --file notes.txt --chat {file_id} hello"),
            format!("chat send --file=notes.txt --chat={file_id} hello"),
        ] {
            let Command::ChatSend { file, chat, text } =
                parse("neha-worker", &args(&line)).unwrap()
            else {
                panic!("a chat send");
            };
            assert_eq!(file, std::path::PathBuf::from("notes.txt"));
            assert_eq!(chat, Some(file_id));
            assert_eq!(text.as_deref(), Some("hello"));
        }
        assert!(
            parse(
                "neha-worker",
                &args("chat send --file=notes.txt --chat=not-an-id")
            )
            .is_err()
        );
    }

    #[test]
    fn a_file_get_accepts_an_inline_out_path() {
        let file_id = neha::id::Id::new();
        let Command::FileGet { file, out } = parse(
            "neha-worker",
            &args(&format!("file get {file_id} --out=/tmp/out.md")),
        )
        .unwrap() else {
            panic!("a file get");
        };
        assert_eq!(file, file_id);
        assert_eq!(out, Some(std::path::PathBuf::from("/tmp/out.md")));
    }

    #[test]
    fn a_file_put_names_one_path_and_takes_json_before_or_after_it() {
        for line in [
            "file put checkout.png",
            "file put --json checkout.png",
            "file put checkout.png --json",
            // After `--` a dash word is the path, not an option or help.
            "file put --json -- --help",
        ] {
            let Command::FilePut { path, json } = parse("neha-worker", &args(line)).unwrap() else {
                panic!("a file put: {line}");
            };
            let expected = if line.ends_with("-- --help") {
                "--help"
            } else {
                "checkout.png"
            };
            assert_eq!(path, std::path::PathBuf::from(expected), "{line}");
            assert_eq!(json, line.contains("--json"), "{line}");
        }

        // A missing path, an unknown or valued option, and a second path are
        // refused; help prints the syntax.
        assert!(matches!(
            parse("neha-worker", &args("file put --help")).unwrap(),
            Command::Help
        ));
        for line in [
            "file put",
            "file put --unknown checkout.png",
            "file put -j checkout.png",
            "file put --json=yes checkout.png",
            "file put one.png two.png",
        ] {
            assert!(parse("neha-worker", &args(line)).is_err(), "{line}");
        }
    }

    #[test]
    fn a_bot_page_save_accepts_the_documented_and_legacy_file_forms() {
        let id = neha::id::Id::new().to_string();
        for line in [
            "--file page.html --title Report".to_owned(),
            "page.html --title Report".to_owned(),
        ] {
            let Command::PageSave { file, title, page } = page_save(&args(&line)).unwrap() else {
                panic!("a page save");
            };
            assert_eq!(file, std::path::PathBuf::from("page.html"));
            assert_eq!(title.as_deref(), Some("Report"));
            assert_eq!(page, None);
        }
        let Command::PageSave { page, .. } =
            page_save(&args(&format!("--file p.html --page {id}"))).unwrap()
        else {
            panic!("a page update");
        };
        assert_eq!(page.map(|page| page.to_string()), Some(id));

        // The two spellings are alternatives, never a pair.
        for line in [
            "--file page.html page.html --title Report",
            "--file one.html --file two.html --title Report",
        ] {
            let error = page_save(&args(line))
                .err()
                .expect("one file form")
                .to_string();
            assert!(
                error.contains("names the HTML file once"),
                "{line}: {error}"
            );
        }
    }

    #[test]
    fn a_double_dash_makes_every_later_word_literal() {
        let Command::ChatSend { text, .. } = parse(
            "neha-worker",
            &args("chat send --file=source.txt -- --help"),
        )
        .unwrap() else {
            panic!("a chat send");
        };
        assert_eq!(text.as_deref(), Some("--help"));

        // Before `--`, the same word is still help.
        assert!(matches!(
            parse("neha-worker", &args("chat send --file=source.txt --help")).unwrap(),
            Command::Help
        ));
    }

    #[test]
    fn a_new_page_needs_a_title_and_a_message_needs_a_file() {
        assert!(page_save(&args("--file page.html")).is_err());
        assert!(page_save(&args("--page 01890a5d-ac96-774b-bcce-b302099a8057")).is_err());
        assert!(parse("neha-worker", &args("chat send hello")).is_err());
        assert!(parse("neha-worker", &args("file get")).is_err());
    }

    #[test]
    fn the_read_only_pull_commands_parse_their_documented_flags() {
        assert!(matches!(
            parse("neha-worker", &args("board read")).unwrap(),
            Command::BoardRead {
                json: false,
                no_canvas: false
            }
        ));
        assert!(matches!(
            parse("neha-worker", &args("board read --json --no-canvas")).unwrap(),
            Command::BoardRead {
                json: true,
                no_canvas: true
            }
        ));
        assert!(matches!(
            parse("neha-worker", &args("task list --json")).unwrap(),
            Command::TaskList { json: true }
        ));
        assert!(matches!(
            parse("neha-worker", &args("thread list")).unwrap(),
            Command::ThreadList {
                limit: 20,
                before_seq: None,
                json: false,
            }
        ));
        let Command::ThreadList {
            limit,
            before_seq,
            json,
        } = parse(
            "neha-worker",
            &args("thread list --limit 5 --before-seq 42 --json"),
        )
        .unwrap()
        else {
            panic!("a thread list");
        };
        assert_eq!(limit, 5);
        assert_eq!(before_seq, Some(neha::seq::Seq::from_i64(42).unwrap()));
        assert!(json);
        for line in [
            "thread list --group 0190a5d0-0000-7000-8000-000000000005",
            "thread list --board 0190a5d0-0000-7000-8000-000000000005",
            "thread list 0190a5d0-0000-7000-8000-000000000005",
        ] {
            let error = parse("neha-worker", &args(line))
                .err()
                .expect("group and board are refused")
                .to_string();
            assert!(error.contains("built-in group_read"), "{line}: {error}");
        }
        for line in [
            "task list --group 0190a5d0-0000-7000-8000-000000000005",
            "task list --board 0190a5d0-0000-7000-8000-000000000005",
        ] {
            let error = parse("neha-worker", &args(line))
                .err()
                .expect("group and board are refused")
                .to_string();
            assert!(
                error.contains("built-in task_list or group_read"),
                "{line}: {error}"
            );
        }
        for line in ["thread list --unknown", "thread list --before-seq 007"] {
            assert!(parse("neha-worker", &args(line)).is_err(), "{line}");
        }

        let task = neha::id::Id::new();
        let Command::TaskGet {
            task: shown,
            tail,
            json,
        } = parse(
            "neha-worker",
            &args(&format!("task get {task} --tail 3 --json")),
        )
        .unwrap()
        else {
            panic!("a task get");
        };
        assert_eq!(shown, task);
        assert_eq!(tail, 3);
        assert!(json);

        let thread = neha::id::Id::new();
        let Command::ThreadRead {
            thread: shown,
            tail,
            before_seq,
            json,
        } = parse(
            "neha-worker",
            &args(&format!("thread read {thread} --tail=1000")),
        )
        .unwrap()
        else {
            panic!("a thread read");
        };
        assert_eq!(shown, thread);
        assert_eq!(tail, 100, "a pull caps its tail at 100");
        assert_eq!(before_seq, None);
        assert!(!json);

        let Command::ThreadRead {
            before_seq: Some(cursor),
            ..
        } = parse(
            "neha-worker",
            &args(&format!("thread read {thread} --before-seq 42")),
        )
        .unwrap()
        else {
            panic!("a thread read before a cursor");
        };
        assert_eq!(cursor, neha::seq::Seq::from_i64(42).unwrap());

        for line in [
            "board --help",
            "board read --help",
            "task --help",
            "task list --help",
            "task get -h",
            "thread --help",
            "thread read --help",
        ] {
            assert!(
                matches!(parse("neha-worker", &args(line)).unwrap(), Command::Help),
                "{line}"
            );
        }
        assert!(parse("neha-worker", &args("task get")).is_err());
        assert!(parse("neha-worker", &args("thread read not-an-id")).is_err());
        assert!(
            parse(
                "neha-worker",
                &args(&format!("thread read {thread} --before-seq x"))
            )
            .is_err()
        );
        assert!(
            parse(
                "neha-worker",
                &args(&format!("thread read {thread} --before-seq 007"))
            )
            .is_err()
        );
        assert!(parse("neha-worker", &args("task list --unknown")).is_err());
        assert!(parse("neha-worker", &args("board read --unknown")).is_err());
        // Only a Thread read pages backwards; a Task read follows its Thread
        // forward from the root.
        assert!(
            parse(
                "neha-worker",
                &args(&format!("task get {thread} --before-seq 42"))
            )
            .is_err()
        );
    }

    #[test]
    fn a_bot_library_list_parses_json_help_and_rejects_unknown_flags() {
        assert!(matches!(
            parse("neha-worker", &args("library list")).unwrap(),
            Command::LibraryList { json: false }
        ));
        assert!(matches!(
            parse("neha-worker", &args("library list --json")).unwrap(),
            Command::LibraryList { json: true }
        ));
        for line in ["library --help", "library list --help", "library list -h"] {
            assert!(
                matches!(parse("neha-worker", &args(line)).unwrap(), Command::Help),
                "{line}"
            );
        }
        assert!(parse("neha-worker", &args("library list --unknown")).is_err());
        assert!(parse("neha-worker", &args("library list -j")).is_err());
    }

    #[test]
    fn a_bot_page_get_parses_id_and_out_options_and_rejects_bad_inputs() {
        let page_id = neha::id::Id::new();
        let Command::PageGet { page, out } =
            parse("neha-worker", &args(&format!("page get {page_id}"))).unwrap()
        else {
            panic!("a page get");
        };
        assert_eq!(page, page_id);
        assert_eq!(out, None);

        for line in [
            format!("page get {page_id} --out /tmp/page.html"),
            format!("page get {page_id} --out=/tmp/page.html"),
        ] {
            let Command::PageGet { page, out } = parse("neha-worker", &args(&line)).unwrap() else {
                panic!("a page get with --out");
            };
            assert_eq!(page, page_id);
            assert_eq!(out, Some(std::path::PathBuf::from("/tmp/page.html")));
        }

        for line in ["page get --help", "page get -h"] {
            assert!(
                matches!(parse("neha-worker", &args(line)).unwrap(), Command::Help),
                "{line}"
            );
        }

        for line in [
            format!("page get -o /tmp/page.html {page_id}"),
            format!("page get {page_id} -o /tmp/page.html"),
        ] {
            let error = parse("neha-worker", &args(&line))
                .err()
                .expect("short flag -o must be rejected");
            assert!(
                error.to_string().contains("unknown option -o"),
                "{line}: {error}"
            );
        }

        assert!(parse("neha-worker", &args("page get")).is_err());
    }

    #[test]
    fn shared_bot_cli_catalog_stays_in_sync_with_worker_parser() {
        use neha_computer_daemon::daemon::bot::{BOT_CLI_FAMILIES, BOT_CLI_SYNTAX_LINES};

        let mut total = 0usize;
        for family in BOT_CLI_FAMILIES {
            if family.subcommands.is_empty() {
                total += 1;
                assert!(matches!(
                    parse("neha", &args(&format!("{} --help", family.name))).unwrap(),
                    Command::Help
                ));
            } else {
                for verb in family.subcommands {
                    total += 1;
                    assert!(matches!(
                        parse("neha", &args(&format!("{} {} --help", family.name, verb))).unwrap(),
                        Command::Help
                    ));
                }
                for alias in family.aliases {
                    assert!(matches!(
                        parse("neha", &args(&format!("{} {} --help", family.name, alias))).unwrap(),
                        Command::Help
                    ));
                }
            }
        }
        assert_eq!(total, BOT_CLI_SYNTAX_LINES.len());
    }
}
