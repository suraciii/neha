//! `neha-worker` runs one Hosted Computer and its Bots' CLI commands.
//!
//! The Worker image installs this binary as `/usr/local/bin/neha-worker` and
//! links `/usr/local/bin/neha` to it, so a Bot's shell keeps the three commands
//! `specs/cli/product.md` promises: `neha file get <id>`,
//! `neha chat send --file <path>`, and
//! `neha page save --file <path> --title <title>`. The same binary with no
//! command, or with `worker` / `computer worker`, runs the Computer channel
//! daemon the Supervisor starts.
//!
//! It links only `neha`, `reqwest`, and this crate's daemon; the argument
//! surface is deliberately the three command contracts, not a second copy of
//! the full CLI.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail};
use neha::id::Id;

use neha_computer::daemon;
use neha_computer::daemon::bot::BotSession;
use neha_computer::daemon::diag::{self, Mode};

/// The stack the entry point runs on, matching the CLI's own headroom.
const COMMAND_STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() -> ExitCode {
    match std::thread::Builder::new()
        .name("main".to_owned())
        .stack_size(COMMAND_STACK_BYTES)
        .spawn(run)
    {
        Ok(handle) => match handle.join() {
            Ok(Ok(())) => ExitCode::SUCCESS,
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

/// What this invocation runs.
enum Command {
    /// The Computer channel daemon: the container's default entry point.
    Worker,
    /// Print the command list and exit without starting anything.
    Help,
    /// `neha file get <id> [--out <path>]`.
    FileGet { file: Id, out: Option<PathBuf> },
    /// `neha chat send --file <path> [--chat <id>] [text]`.
    ChatSend {
        file: PathBuf,
        chat: Option<Id>,
        text: Option<String>,
    },
    /// `neha page save --file <path> --title <title> [--page <id>]`.
    PageSave {
        file: PathBuf,
        title: Option<String>,
        page: Option<Id>,
    },
}

fn run() -> Result<()> {
    // The WebSocket channel and the Bot's HTTP client share one rustls
    // provider; install it once before either can open a TLS connection.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = parse(&args)?;
    match command {
        Command::Worker => {
            diag::init(Mode::Computer)?;
            worker()
        }
        Command::Help => Ok(()),
        Command::FileGet { file, out } => {
            diag::init(Mode::Cli)?;
            block_on(async { BotSession::from_env()?.file_get(file, out.as_deref()).await })
        }
        Command::ChatSend { file, chat, text } => {
            diag::init(Mode::Cli)?;
            block_on(async {
                BotSession::from_env()?
                    .chat_send(&file, chat, text.as_deref())
                    .await
            })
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
            })
        }
    }
}

/// Runs one command future on the runtime the daemon and the Bot client need.
fn block_on<F>(future: F) -> Result<()>
where
    F: std::future::Future<Output = Result<()>>,
{
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("cannot start the Worker runtime")?;
    runtime.block_on(future)
}

/// Runs the Computer channel daemon on its own runtime.
fn worker() -> Result<()> {
    block_on(daemon::worker())
}

/// Parses the multicall command line.
///
/// The parser is hand-written because the binary links no argument library:
/// the Worker image needs three fixed commands, and the CLI owns everything
/// else.
fn parse(args: &[String]) -> Result<Command> {
    let Some(first) = args.first().map(String::as_str) else {
        // The image's ENTRYPOINT passes no argument; the default is the daemon.
        return Ok(Command::Worker);
    };
    match first {
        "worker" => {
            expect_end(&args[1..])?;
            Ok(Command::Worker)
        }
        "computer" => match args.get(1).map(String::as_str) {
            Some("worker") => {
                expect_end(&args[2..])?;
                Ok(Command::Worker)
            }
            Some(other) => {
                bail!("unknown computer command {other:?}; a Worker serves `computer worker`")
            }
            None => bail!("`computer` needs a command; a Worker serves `computer worker`"),
        },
        "file" => match args.get(1).map(String::as_str) {
            Some("get") => file_get(&args[2..]),
            Some("--help" | "-h") => {
                print_file_help();
                Ok(Command::Help)
            }
            Some(other) => {
                bail!("unknown file command {other:?}; a Bot's shell runs `file get <id>`")
            }
            None => bail!("`file` needs a command; a Bot's shell runs `file get <id>`"),
        },
        "chat" => match args.get(1).map(String::as_str) {
            Some("send") => chat_send(&args[2..]),
            Some("--help" | "-h") => {
                print_chat_help();
                Ok(Command::Help)
            }
            Some(other) => bail!(
                "unknown chat command {other:?}; a Bot's shell runs `chat send --file <path>`"
            ),
            None => bail!("`chat` needs a command; a Bot's shell runs `chat send --file <path>`"),
        },
        "page" => match args.get(1).map(String::as_str) {
            Some("save") => page_save(&args[2..]),
            Some("--help" | "-h") => {
                print_page_help();
                Ok(Command::Help)
            }
            Some(other) => bail!(
                "unknown page command {other:?}; a Bot's shell runs `page save --file <path> --title <title>`"
            ),
            None => bail!(
                "`page` needs a command; a Bot's shell runs `page save --file <path> --title <title>`"
            ),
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
            "unknown command {other:?}; neha-worker runs the Worker daemon or a Bot's `file get`, `chat send --file`, and `page save`"
        ),
    }
}

/// Parses `file get <id> [--out <path>]`.
fn file_get(args: &[String]) -> Result<Command> {
    if wants_help(args) {
        print_file_help();
        return Ok(Command::Help);
    }
    let mut file = None;
    let mut out = None;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if let Some((name, inline)) = long_flag(arg) {
            match name {
                "out" => out = Some(PathBuf::from(take_value(args, &mut index, inline, "out")?)),
                _ => bail!("unknown option --{name} for `file get`"),
            }
        } else if arg.starts_with('-') {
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

/// Parses `chat send --file <path> [--chat <id>] [text]`.
fn chat_send(args: &[String]) -> Result<Command> {
    if wants_help(args) {
        print_chat_help();
        return Ok(Command::Help);
    }
    let mut file = None;
    let mut chat = None;
    let mut text = None;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if let Some((name, inline)) = long_flag(arg) {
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
        } else if arg.starts_with('-') {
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
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if let Some((name, inline)) = long_flag(arg) {
            match name {
                "file" => {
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
        } else if arg.starts_with('-') {
            bail!("unknown option {arg} for `page save`");
        } else if file.is_none() {
            file = Some(PathBuf::from(arg));
        } else {
            bail!("unknown argument {arg:?} for `page save`");
        }
        index += 1;
    }
    let file = file.context("`page save` needs `--file <path>`")?;
    if page.is_none() && title.is_none() {
        bail!("a new Page needs --title");
    }
    Ok(Command::PageSave { file, title, page })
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

/// Returns whether a subcommand was asked for its own help.
fn wants_help(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--help" || arg == "-h")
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

/// Prints the `file` command's syntax.
fn print_file_help() {
    println!("neha file get <id> [--out <path>]");
    println!();
    println!("  <id>        the File to download into the Bot's directory");
    println!("  --out PATH  write here instead of $HOME/<name>");
}

/// Prints the `chat` command's syntax.
fn print_chat_help() {
    println!("neha chat send --file <path> [--chat <id>] [text]");
    println!();
    println!("  --file PATH  the File in the Bot's directory to send");
    println!("  --chat ID    the Chat the token is bound to (optional)");
    println!("  text         an optional Message body");
}

/// Prints the `page` command's syntax.
fn print_page_help() {
    println!("neha page save --file <path> --title <title> [--page <id>]");
    println!();
    println!("  --file PATH   the HTML file to save");
    println!("  --title TITLE the title a new Page receives");
    println!("  --page ID     append a version to this Page instead");
}

/// Refuses arguments after a command that takes none.
fn expect_end(args: &[String]) -> Result<()> {
    match args.first() {
        Some(extra) => bail!("unexpected argument {extra:?}"),
        None => Ok(()),
    }
}

/// Prints the commands the Worker image exposes.
fn print_help() {
    println!("neha-worker — a Hosted Computer's daemon and its Bot CLI");
    println!();
    println!("  neha-worker                    run the Computer worker daemon");
    println!("  neha-worker worker             run the Computer worker daemon");
    println!("  neha-worker computer worker    run the Computer worker daemon");
    println!("  neha file get <id> [--out <path>]");
    println!("  neha chat send --file <path> [--chat <id>] [text]");
    println!("  neha page save --file <path> --title <title> [--page <id>]");
    println!();
    println!("  Every command accepts `--help` for its own syntax.");
}

#[cfg(test)]
mod tests {
    use super::{Command, page_save, parse};

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn the_entry_point_defaults_to_the_worker_daemon() {
        assert!(matches!(parse(&[]).unwrap(), Command::Worker));
        assert!(matches!(parse(&args("worker")).unwrap(), Command::Worker));
        assert!(matches!(
            parse(&args("computer worker")).unwrap(),
            Command::Worker
        ));
    }

    #[test]
    fn help_and_version_exit_without_starting_the_daemon() {
        for line in ["help", "--help", "-h", "--version"] {
            assert!(
                matches!(parse(&args(line)).unwrap(), Command::Help),
                "{line}"
            );
        }
        for line in [
            "file --help",
            "file get --help",
            "chat --help",
            "chat send --help",
            "page --help",
            "page save --help",
        ] {
            assert!(
                matches!(parse(&args(line)).unwrap(), Command::Help),
                "{line}"
            );
        }
    }

    #[test]
    fn a_bot_chat_send_accepts_long_options_with_and_without_equals() {
        let file_id = neha::id::Id::new();
        for line in [
            format!("chat send --file notes.txt --chat {file_id} hello"),
            format!("chat send --file=notes.txt --chat={file_id} hello"),
        ] {
            let Command::ChatSend { file, chat, text } = parse(&args(&line)).unwrap() else {
                panic!("a chat send");
            };
            assert_eq!(file, std::path::PathBuf::from("notes.txt"));
            assert_eq!(chat, Some(file_id));
            assert_eq!(text.as_deref(), Some("hello"));
        }
        assert!(parse(&args("chat send --file=notes.txt --chat=not-an-id")).is_err());
    }

    #[test]
    fn a_file_get_accepts_an_inline_out_path() {
        let file_id = neha::id::Id::new();
        let Command::FileGet { file, out } =
            parse(&args(&format!("file get {file_id} --out=/tmp/out.md"))).unwrap()
        else {
            panic!("a file get");
        };
        assert_eq!(file, file_id);
        assert_eq!(out, Some(std::path::PathBuf::from("/tmp/out.md")));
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
    }

    #[test]
    fn a_new_page_needs_a_title_and_a_message_needs_a_file() {
        assert!(page_save(&args("--file page.html")).is_err());
        assert!(page_save(&args("--page 01890a5d-ac96-774b-bcce-b302099a8057")).is_err());
        assert!(parse(&args("chat send hello")).is_err());
        assert!(parse(&args("file get")).is_err());
    }
}
