//! The `neha computer service` command family.
//!
//! On Linux, this installs and manages a systemd unit that runs
//! `neha computer run`. The default user unit needs no root privileges; the
//! system unit writes under `/etc/systemd/system` and runs as the account that
//! owns the pairing. Every other platform refuses clearly.

use std::path::PathBuf;

use anyhow::Result;
use clap::Subcommand;

/// The `neha computer service` commands.
#[derive(Subcommand)]
pub(in crate::cli) enum ServiceCommand {
    /// Install or update the systemd service and start it.
    ///
    /// The service runs `neha computer run` with the saved pairing. Pass
    /// --space to serve one Space or --workspace to override its Workspace.
    Install {
        /// The Space URL or stable key to serve; defaults to every paired Space.
        #[arg(long, value_name = "URL_OR_KEY")]
        space: Option<String>,
        /// The Workspace root that holds one folder per Bot.
        #[arg(long, value_name = "DIR")]
        workspace: Option<PathBuf>,
        /// Install a system unit under /etc/systemd/system instead of a user unit.
        #[arg(long)]
        system: bool,
    },
    /// Stop, disable, and remove the systemd service.
    Uninstall {
        /// Remove the system unit under /etc/systemd/system.
        #[arg(long)]
        system: bool,
    },
    /// Start the installed systemd service.
    Start {
        /// Operate on the system unit under /etc/systemd/system.
        #[arg(long)]
        system: bool,
    },
    /// Stop the installed systemd service.
    Stop {
        /// Operate on the system unit under /etc/systemd/system.
        #[arg(long)]
        system: bool,
    },
    /// Restart the installed systemd service.
    Restart {
        /// Operate on the system unit under /etc/systemd/system.
        #[arg(long)]
        system: bool,
    },
    /// Show the unit path, installation, state, and a short status summary.
    Status {
        /// Operate on the system unit under /etc/systemd/system.
        #[arg(long)]
        system: bool,
        /// Print the status as structured JSON.
        #[arg(long)]
        json: bool,
    },
}

#[cfg(target_os = "linux")]
pub(super) fn run(command: ServiceCommand) -> Result<()> {
    linux::run(command)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn run(_command: ServiceCommand) -> Result<()> {
    anyhow::bail!(
        "`neha computer service` manages Linux systemd services; on macOS or Windows, use the \
         Neha desktop app or run `neha computer run` in the foreground"
    )
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::BTreeMap;
    use std::fmt::Write as _;
    use std::fs;
    use std::io::ErrorKind;
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use anyhow::{Context as _, Result, anyhow, bail};
    use serde::Serialize;

    use super::ServiceCommand;

    /// The systemd unit name.
    const UNIT_NAME: &str = "neha-computer.service";
    /// The system unit directory.
    const SYSTEM_UNIT_DIRECTORY: &str = "/etc/systemd/system";

    /// Which systemd manager and unit location a command uses.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Scope {
        /// A per-user manager under `~/.config/systemd/user`.
        User,
        /// The system manager under `/etc/systemd/system`.
        System,
    }

    impl Scope {
        fn of(system: bool) -> Self {
            if system { Self::System } else { Self::User }
        }

        fn is_system(self) -> bool {
            self == Self::System
        }

        fn as_str(self) -> &'static str {
            match self {
                Self::User => "user",
                Self::System => "system",
            }
        }

        fn privilege_hint(self) -> &'static str {
            if self.is_system() {
                "; run with sudo or omit --system"
            } else {
                ""
            }
        }
    }

    /// A command result detached from the process handle so tests can inject one.
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct CommandResult {
        success: bool,
        stdout: String,
        stderr: String,
    }

    /// Runs an external command. Production uses `std::process::Command`; tests
    /// substitute a recorder.
    trait Runner {
        fn run(&self, program: &str, arguments: &[String]) -> Result<CommandResult>;
    }

    struct ProcessRunner;

    impl Runner for ProcessRunner {
        fn run(&self, program: &str, arguments: &[String]) -> Result<CommandResult> {
            let output = Command::new(program)
                .args(arguments)
                .output()
                .with_context(|| format!("cannot run {program}"))?;
            Ok(CommandResult {
                success: output.status.success(),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            })
        }
    }

    /// The account a unit runs as, and the login account whose linger matters.
    #[derive(Clone, Debug)]
    struct Account {
        /// The `User=` value for a system unit; absent for a user unit.
        unit_account: Option<String>,
        /// The user whose linger state a user unit depends on.
        login_user: Option<String>,
        /// The account's home directory, when it is known.
        home: Option<PathBuf>,
    }

    /// Everything one rendered unit pins.
    struct UnitSpec<'a> {
        scope: Scope,
        executable: &'a Path,
        space: Option<&'a str>,
        workspace: Option<&'a Path>,
        config_directory: &'a Path,
        account: Option<&'a str>,
    }

    /// The stable status answer, printed as text or JSON.
    #[derive(Debug, Serialize)]
    struct ServiceStatus {
        version: u32,
        unit: &'static str,
        scope: &'static str,
        unit_path: String,
        installed: bool,
        load_state: Option<String>,
        active_state: Option<String>,
        sub_state: Option<String>,
        unit_file_state: Option<String>,
        enabled: Option<bool>,
        result: Option<String>,
        exec_main_status: Option<i32>,
        exec_main_code: Option<String>,
        n_restarts: Option<u32>,
        main_pid: Option<u32>,
        linger: Option<bool>,
        summary: String,
    }

    /// Serves one `computer service` command.
    pub(super) fn run(command: ServiceCommand) -> Result<()> {
        let runner = ProcessRunner;
        match command {
            ServiceCommand::Install {
                space,
                workspace,
                system,
            } => install_command(
                Scope::of(system),
                space.as_deref(),
                workspace.as_deref(),
                &runner,
            ),
            ServiceCommand::Uninstall { system } => {
                let scope = Scope::of(system);
                let unit_path = resolve_unit_path(scope)?;
                if !unit_path.exists() {
                    println!("{UNIT_NAME} is not installed at {}.", unit_path.display());
                    return Ok(());
                }
                uninstall(&unit_path, scope, &runner)?;
                println!("Removed {} at {}.", UNIT_NAME, unit_path.display());
                Ok(())
            }
            ServiceCommand::Start { system } => {
                let scope = Scope::of(system);
                let unit_path = resolve_unit_path(scope)?;
                control(&unit_path, scope, "start", &runner)?;
                println!("Started {UNIT_NAME}.");
                Ok(())
            }
            ServiceCommand::Stop { system } => {
                let scope = Scope::of(system);
                let unit_path = resolve_unit_path(scope)?;
                control(&unit_path, scope, "stop", &runner)?;
                println!("Stopped {UNIT_NAME}.");
                Ok(())
            }
            ServiceCommand::Restart { system } => {
                let scope = Scope::of(system);
                let unit_path = resolve_unit_path(scope)?;
                control(&unit_path, scope, "restart", &runner)?;
                println!("Restarted {UNIT_NAME}.");
                Ok(())
            }
            ServiceCommand::Status { system, json } => {
                let scope = Scope::of(system);
                let unit_path = resolve_unit_path(scope)?;
                let user = if scope == Scope::User {
                    current_user()
                } else {
                    None
                };
                let status = status(scope, &unit_path, user.as_deref(), &runner)?;
                print_status(&status, json)
            }
        }
    }

    /// Validates the pairing, renders the unit, writes it, and enables it.
    fn install_command(
        scope: Scope,
        space: Option<&str>,
        workspace: Option<&Path>,
        runner: &dyn Runner,
    ) -> Result<()> {
        let unit_path = resolve_unit_path(scope)?;
        let account = target_account(scope)?;
        let config_directory = config_directory_for(scope, &account)?;
        let canonical_workspace = crate::computer::validate_service_pairing(
            &config_directory,
            account.home.as_deref(),
            space,
            workspace,
        )?;
        // The unit pins the same configuration directory the validation read.
        let config_directory = fs::canonicalize(&config_directory).with_context(|| {
            format!(
                "cannot resolve the Local Computer configuration directory {}",
                config_directory.display()
            )
        })?;
        let executable = std::env::current_exe()
            .context("cannot find the neha executable")?
            .canonicalize()
            .context("cannot resolve the neha executable")?;
        let space = space
            .map(crate::computer::normalized_any_space_url)
            .transpose()?;
        let unit = render_unit(&UnitSpec {
            scope,
            executable: &executable,
            space: space.as_deref(),
            workspace: canonical_workspace.as_deref(),
            config_directory: &config_directory,
            account: account.unit_account.as_deref(),
        })?;
        install(&unit_path, &unit, scope, runner)?;
        println!("Installed {UNIT_NAME} at {}.", unit_path.display());
        if scope == Scope::User {
            let linger = linger_of(runner, account.login_user.as_deref());
            if linger != Some(true) {
                println!(
                    "Tip: run \"sudo loginctl enable-linger $USER\" so the service stays up after \
                     you log out"
                );
            }
        }
        Ok(())
    }

    /// Returns the target account for a unit.
    ///
    /// A user unit runs as the invoking user without a `User=` line. A system
    /// unit must name the account that owns the pairing, never root: running
    /// Bots' native actions as root is outside the product's boundary, and
    /// `sudo` supplies `SUDO_USER` so the common system install works.
    fn target_account(scope: Scope) -> Result<Account> {
        match scope {
            Scope::User => {
                let home = std::env::var_os("HOME")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from);
                Ok(Account {
                    unit_account: None,
                    login_user: current_user(),
                    home,
                })
            }
            Scope::System => {
                let name = std::env::var("SUDO_USER")
                    .ok()
                    .filter(|value| !value.is_empty())
                    .or_else(current_user)
                    .context("cannot determine the account a system unit should run as")?;
                validate_account(&name)?;
                if name == "root" {
                    bail!(
                        "a system service must run as the account that owns the Computer pairing, \
                         not root; run this command from that account (sudo preserves SUDO_USER)"
                    );
                }
                let home = passwd_home(&name).with_context(|| {
                    format!("cannot find the home directory of the account {name:?}")
                })?;
                Ok(Account {
                    unit_account: Some(name),
                    login_user: None,
                    home: Some(home),
                })
            }
        }
    }

    /// Returns the configuration directory the unit will read.
    fn config_directory_for(scope: Scope, account: &Account) -> Result<PathBuf> {
        match scope {
            Scope::User => {
                let directory = neha_computer::daemon::config_directory()
                    .context("cannot locate the Local Computer configuration directory")?;
                absolute(&directory)
            }
            Scope::System => {
                if let Some(directory) = std::env::var_os("NEHA_COMPUTER_HOME")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
                {
                    return absolute(&directory);
                }
                let home = account
                    .home
                    .as_deref()
                    .context("cannot determine the system account's home directory")?;
                absolute(&home.join(".config").join("neha"))
            }
        }
    }

    /// Resolves the user or system unit path without creating it.
    fn resolve_unit_path(scope: Scope) -> Result<PathBuf> {
        let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let home = std::env::var_os("HOME").map(PathBuf::from);
        unit_path_for(scope, xdg.as_deref(), home.as_deref())
    }

    /// Resolves a unit path from explicit environment values.
    fn unit_path_for(
        scope: Scope,
        xdg_config_home: Option<&Path>,
        home: Option<&Path>,
    ) -> Result<PathBuf> {
        match scope {
            Scope::System => Ok(Path::new(SYSTEM_UNIT_DIRECTORY).join(UNIT_NAME)),
            Scope::User => {
                let base = match xdg_config_home.filter(|path| path.is_absolute()) {
                    Some(base) => base.to_path_buf(),
                    None => home
                        .context("HOME is not set; cannot locate ~/.config/systemd/user")?
                        .join(".config"),
                };
                if !base.is_absolute() {
                    bail!(
                        "the user unit directory must be absolute; HOME must be an absolute path"
                    );
                }
                Ok(base.join("systemd").join("user").join(UNIT_NAME))
            }
        }
    }

    /// Renders the deterministic systemd unit.
    fn render_unit(spec: &UnitSpec<'_>) -> Result<String> {
        let executable = absolute_text(spec.executable, "the executable path")?;
        let config_directory = absolute_text(spec.config_directory, "the configuration directory")?;
        let mut argv = vec![executable, "computer".to_owned(), "run".to_owned()];
        if let Some(space) = spec.space {
            validate_text(space, "the Space")?;
            argv.push("--space".to_owned());
            argv.push(space.to_owned());
        }
        if let Some(workspace) = spec.workspace {
            argv.push("--workspace".to_owned());
            argv.push(absolute_text(workspace, "the Workspace path")?);
        }
        let exec_start = argv
            .iter()
            .map(|argument| systemd_quote(argument))
            .collect::<Result<Vec<_>>>()?
            .join(" ");
        let environment = systemd_environment("NEHA_COMPUTER_HOME", &config_directory)?;
        let mut unit = String::new();
        unit.push_str("[Unit]\n");
        unit.push_str("Description=Neha Local Computer\n");
        unit.push_str("After=network-online.target\n");
        unit.push_str("Wants=network-online.target\n\n");
        unit.push_str("[Service]\n");
        unit.push_str("Type=simple\n");
        if let Some(account) = spec.account {
            validate_account(account)?;
            let _ = writeln!(unit, "User={account}");
        }
        let _ = writeln!(unit, "Environment={environment}");
        let _ = writeln!(unit, "ExecStart={exec_start}");
        unit.push_str("Restart=on-failure\n");
        unit.push_str("RestartSec=5\n\n");
        unit.push_str("[Install]\n");
        unit.push_str(if spec.scope.is_system() {
            "WantedBy=multi-user.target\n"
        } else {
            "WantedBy=default.target\n"
        });
        Ok(unit)
    }

    /// Quotes one systemd command-line token so no character can inject a new
    /// token, unit line, environment expression, or specifier expansion.
    fn systemd_quote(value: &str) -> Result<String> {
        validate_text(value, "the systemd command argument")?;
        let mut quoted = String::with_capacity(value.len() + 2);
        quoted.push('"');
        for character in value.chars() {
            match character {
                '\\' => quoted.push_str("\\\\"),
                '"' => quoted.push_str("\\\""),
                '%' => quoted.push_str("%%"),
                '$' => quoted.push_str("$$"),
                _ => quoted.push(character),
            }
        }
        quoted.push('"');
        Ok(quoted)
    }

    /// Renders one `Environment=` assignment. Systemd expands specifiers there
    /// but not `$`, so only `%` needs doubling.
    fn systemd_environment(name: &str, value: &str) -> Result<String> {
        if name.is_empty()
            || !name
                .chars()
                .all(|character| character.is_ascii_uppercase() || character == '_')
        {
            bail!("not a systemd environment variable name: {name:?}");
        }
        validate_text(value, "the systemd environment value")?;
        let mut quoted = String::new();
        quoted.push('"');
        quoted.push_str(name);
        quoted.push('=');
        for character in value.chars() {
            match character {
                '\\' => quoted.push_str("\\\\"),
                '"' => quoted.push_str("\\\""),
                '%' => quoted.push_str("%%"),
                _ => quoted.push(character),
            }
        }
        quoted.push('"');
        Ok(quoted)
    }

    /// Rejects empty, non-absolute, non-UTF-8, or control-character paths.
    fn absolute_text(path: &Path, what: &str) -> Result<String> {
        if !path.is_absolute() {
            bail!("{what} must be absolute: {}", path.display());
        }
        let text = path
            .to_str()
            .with_context(|| format!("{what} is not valid UTF-8"))?;
        validate_text(text, what)?;
        Ok(text.to_owned())
    }

    /// Rejects control characters, which could end a unit line.
    fn validate_text(value: &str, what: &str) -> Result<()> {
        if value.chars().any(char::is_control) {
            bail!("{what} cannot contain control characters");
        }
        Ok(())
    }

    /// Validates a Linux login name accepted by systemd's `User=`.
    fn validate_account(name: &str) -> Result<()> {
        let mut characters = name.chars();
        let Some(first) = characters.next() else {
            bail!("the account name is empty");
        };
        if !(first.is_ascii_alphabetic() || first == '_')
            || name.len() > 32
            || !characters.all(|character| {
                character.is_ascii_alphanumeric() || character == '_' || character == '-'
            })
        {
            bail!("not a valid Linux account name: {name:?}");
        }
        Ok(())
    }

    /// Makes a relative path absolute against the current directory without
    /// requiring the target to exist yet.
    fn absolute(path: &Path) -> Result<PathBuf> {
        if path.is_absolute() {
            Ok(path.to_path_buf())
        } else {
            Ok(std::env::current_dir()
                .context("cannot read the current directory")?
                .join(path))
        }
    }

    /// Returns the invoking account's name, if it can be determined.
    fn current_user() -> Option<String> {
        ["USER", "LOGNAME"]
            .iter()
            .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
            .or_else(|| {
                let uid = current_uid()?;
                passwd_name(uid)
            })
    }

    /// Reads the real uid from `/proc/self/status`.
    fn current_uid() -> Option<u32> {
        let status = fs::read_to_string("/proc/self/status").ok()?;
        status
            .lines()
            .find_map(|line| line.strip_prefix("Uid:"))
            .and_then(|values| values.split_whitespace().next())
            .and_then(|uid| uid.parse().ok())
    }

    /// Finds a login name in `/etc/passwd` by uid.
    fn passwd_name(uid: u32) -> Option<String> {
        let passwd = fs::read_to_string("/etc/passwd").ok()?;
        passwd.lines().find_map(|line| {
            let mut fields = line.split(':');
            let name = fields.next()?;
            let _password = fields.next()?;
            let entry_uid = fields.next()?.parse::<u32>().ok()?;
            (entry_uid == uid && !name.is_empty()).then(|| name.to_owned())
        })
    }

    /// Finds a login account's home directory in `/etc/passwd`.
    fn passwd_home(name: &str) -> Result<PathBuf> {
        let passwd = fs::read_to_string("/etc/passwd")
            .context("cannot read /etc/passwd to locate the account's home")?;
        let home = passwd.lines().find_map(|line| {
            let mut fields = line.split(':');
            let entry_name = fields.next()?;
            if entry_name != name {
                return None;
            }
            let _password = fields.next()?;
            let _uid = fields.next()?;
            let _gid = fields.next()?;
            let _gecos = fields.next()?;
            fields.next().filter(|home| !home.is_empty())
        });
        let Some(home) = home else {
            bail!("the account {name:?} has no home directory");
        };
        let home = PathBuf::from(home);
        if !home.is_absolute() {
            bail!("the account {name:?} has a non-absolute home directory");
        }
        Ok(home)
    }

    /// Writes the unit and starts or restarts the service.
    fn install(unit_path: &Path, unit: &str, scope: Scope, runner: &dyn Runner) -> Result<()> {
        write_unit_file(unit_path, unit, scope)?;
        systemctl(scope, &["daemon-reload"], runner)?;
        systemctl(scope, &["enable", UNIT_NAME], runner)?;
        systemctl(scope, &["restart", UNIT_NAME], runner)?;
        Ok(())
    }

    /// Stops, disables, and removes the unit.
    fn uninstall(unit_path: &Path, scope: Scope, runner: &dyn Runner) -> Result<()> {
        systemctl(scope, &["disable", "--now", UNIT_NAME], runner)?;
        match fs::remove_file(unit_path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                return Err(anyhow!(
                    "cannot remove {}: {error}{}",
                    unit_path.display(),
                    scope.privilege_hint()
                ));
            }
        }
        systemctl(scope, &["daemon-reload"], runner)?;
        Ok(())
    }

    /// Starts, stops, or restarts an installed unit.
    fn control(unit_path: &Path, scope: Scope, action: &str, runner: &dyn Runner) -> Result<()> {
        if !unit_path.exists() {
            bail!(
                "not installed: {} does not exist; run `neha computer service install{}` first",
                unit_path.display(),
                if scope.is_system() { " --system" } else { "" }
            );
        }
        systemctl(scope, &[action, UNIT_NAME], runner)?;
        Ok(())
    }

    /// Atomically replaces the unit with a regular 0644 file, mapping
    /// permission errors to a scope-aware hint.
    fn write_unit_file(unit_path: &Path, unit: &str, scope: Scope) -> Result<()> {
        let parent = unit_path
            .parent()
            .context("the unit path has no parent directory")?;
        fs::create_dir_all(parent).map_err(|error| {
            anyhow!(
                "cannot create {}: {error}{}",
                parent.display(),
                scope.privilege_hint()
            )
        })?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let name = unit_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("neha-computer.service");
        let temporary = parent.join(format!(".{name}.{}.{stamp}.tmp", std::process::id()));
        let written = (|| -> std::io::Result<()> {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o644)
                .open(&temporary)?;
            file.write_all(unit.as_bytes())?;
            file.set_permissions(fs::Permissions::from_mode(0o644))?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary, unit_path)
        })();
        if let Err(error) = written {
            let _ = fs::remove_file(&temporary);
            return Err(anyhow!(
                "cannot write {}: {error}{}",
                unit_path.display(),
                scope.privilege_hint()
            ));
        }
        Ok(())
    }

    /// Runs one `systemctl` action against the selected manager.
    fn systemctl(scope: Scope, arguments: &[&str], runner: &dyn Runner) -> Result<CommandResult> {
        let mut full = Vec::with_capacity(arguments.len() + 1);
        if scope == Scope::User {
            full.push("--user".to_owned());
        }
        full.extend(arguments.iter().map(|argument| (*argument).to_owned()));
        let result = runner.run("systemctl", &full)?;
        if !result.success {
            let detail = command_detail(&result);
            let hint = if scope.is_system() && looks_like_permission_failure(&result.stderr) {
                "; run with sudo or omit --system"
            } else {
                ""
            };
            let command = format!("systemctl {}", arguments.join(" "));
            bail!("{command} failed: {detail}{hint}");
        }
        Ok(result)
    }

    /// Returns the most useful lines of a failed command.
    fn command_detail(result: &CommandResult) -> String {
        let stderr = result.stderr.trim();
        if !stderr.is_empty() {
            return stderr.to_owned();
        }
        let stdout = result.stdout.trim();
        if !stdout.is_empty() {
            return stdout.to_owned();
        }
        "command failed with no output".to_owned()
    }

    /// Recognizes the common systemd permission failures in stderr.
    fn looks_like_permission_failure(stderr: &str) -> bool {
        let lower = stderr.to_ascii_lowercase();
        lower.contains("permission denied")
            || lower.contains("access denied")
            || lower.contains("interactive authentication required")
            || lower.contains("must be root")
    }

    /// Queries and summarizes the unit.
    fn status(
        scope: Scope,
        unit_path: &Path,
        user: Option<&str>,
        runner: &dyn Runner,
    ) -> Result<ServiceStatus> {
        let unit_path_text = absolute_text(unit_path, "the unit path")?;
        let installed = unit_path.exists();
        if !installed {
            return Ok(ServiceStatus {
                version: 1,
                unit: UNIT_NAME,
                scope: scope.as_str(),
                unit_path: unit_path_text,
                installed: false,
                load_state: None,
                active_state: None,
                sub_state: None,
                unit_file_state: None,
                enabled: None,
                result: None,
                exec_main_status: None,
                exec_main_code: None,
                n_restarts: None,
                main_pid: None,
                linger: None,
                summary: "not installed".to_owned(),
            });
        }
        let show = systemctl(
            scope,
            &[
                "show",
                "--no-pager",
                "-p",
                "LoadState",
                "-p",
                "ActiveState",
                "-p",
                "SubState",
                "-p",
                "UnitFileState",
                "-p",
                "Result",
                "-p",
                "ExecMainStatus",
                "-p",
                "ExecMainCode",
                "-p",
                "NRestarts",
                "-p",
                "MainPID",
                UNIT_NAME,
            ],
            runner,
        )?;
        let properties = parse_properties(&show.stdout);
        let field = |name: &str| {
            properties
                .get(name)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let unit_file_state = field("UnitFileState");
        let enabled = unit_file_state
            .as_deref()
            .map(|state| state == "enabled" || state == "enabled-runtime");
        let load_state = field("LoadState");
        let active_state = field("ActiveState");
        let sub_state = field("SubState");
        let result = field("Result");
        let exec_main_code = field("ExecMainCode");
        let exec_main_status = field("ExecMainStatus").and_then(|value| value.parse().ok());
        let n_restarts = field("NRestarts").and_then(|value| value.parse().ok());
        let main_pid = field("MainPID").and_then(|value| value.parse().ok());
        let linger = if scope == Scope::User {
            linger_of(runner, user)
        } else {
            None
        };
        let summary = status_summary(
            scope,
            load_state.as_deref(),
            active_state.as_deref(),
            sub_state.as_deref(),
            unit_file_state.as_deref(),
            result.as_deref(),
            n_restarts,
        );
        Ok(ServiceStatus {
            version: 1,
            unit: UNIT_NAME,
            scope: scope.as_str(),
            unit_path: unit_path_text,
            installed: true,
            load_state,
            active_state,
            sub_state,
            unit_file_state,
            enabled,
            result,
            exec_main_status,
            exec_main_code,
            n_restarts,
            main_pid,
            linger,
            summary,
        })
    }

    /// Parses systemd's `Key=Value` property output without relying on order.
    fn parse_properties(stdout: &str) -> BTreeMap<String, String> {
        stdout
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
            .collect()
    }

    /// Builds the one-line status summary.
    fn status_summary(
        scope: Scope,
        load_state: Option<&str>,
        active_state: Option<&str>,
        sub_state: Option<&str>,
        unit_file_state: Option<&str>,
        result: Option<&str>,
        n_restarts: Option<u32>,
    ) -> String {
        if load_state == Some("not-found") {
            let command = if scope.is_system() {
                "neha computer service install --system"
            } else {
                "neha computer service install"
            };
            return format!("installed but not loaded by systemd; run `{command}` to reload it");
        }
        let mut parts = Vec::new();
        match (active_state, sub_state) {
            (Some(active), Some(sub)) => parts.push(format!("{active} ({sub})")),
            (Some(active), None) => parts.push(active.to_owned()),
            _ => {}
        }
        if let Some(state) = unit_file_state
            && !state.is_empty()
        {
            parts.push(state.to_owned());
        }
        if let Some(result) = result {
            parts.push(format!("result {result}"));
        }
        if let Some(restarts) = n_restarts {
            parts.push(format!("{restarts} restarts"));
        }
        if parts.is_empty() {
            "state unavailable".to_owned()
        } else {
            parts.join("; ")
        }
    }

    /// Queries whether the login user has lingering enabled. A missing or
    /// unavailable `loginctl` leaves the answer unknown rather than failing a
    /// lifecycle command.
    fn linger_of(runner: &dyn Runner, user: Option<&str>) -> Option<bool> {
        let user = user?;
        let result = runner
            .run(
                "loginctl",
                &[
                    "show-user".to_owned(),
                    user.to_owned(),
                    "-p".to_owned(),
                    "Linger".to_owned(),
                ],
            )
            .ok()?;
        if !result.success {
            return None;
        }
        result.stdout.lines().find_map(|line| match line.trim() {
            "Linger=yes" => Some(true),
            "Linger=no" => Some(false),
            _ => None,
        })
    }

    /// Prints the status as text or stable JSON.
    fn print_status(status: &ServiceStatus, json: bool) -> Result<()> {
        if json {
            println!("{}", serde_json::to_string_pretty(status)?);
            return Ok(());
        }
        println!("Unit: {} ({})", status.unit, status.scope);
        println!("Path: {}", status.unit_path);
        if !status.installed {
            println!("Installed: no");
            println!(
                "Install it with `neha computer service install{}`.",
                if status.scope == "system" {
                    " --system"
                } else {
                    ""
                }
            );
            return Ok(());
        }
        println!("Installed: yes");
        println!("State: {}", status.summary);
        println!(
            "Enabled: {}",
            status.unit_file_state.as_deref().unwrap_or("unknown")
        );
        if let Some(result) = &status.result {
            let code = status
                .exec_main_status
                .map(|code| format!(" (status {code})"))
                .unwrap_or_default();
            println!("Last result: {result}{code}");
        }
        if let Some(pid) = status.main_pid
            && pid != 0
        {
            println!("Main PID: {pid}");
        }
        if let Some(linger) = status.linger {
            println!("Linger: {}", if linger { "yes" } else { "no" });
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use std::collections::VecDeque;
        use std::sync::Mutex;

        use super::*;

        #[derive(Default)]
        struct FakeRunner {
            calls: Mutex<Vec<(String, Vec<String>)>>,
            results: Mutex<VecDeque<CommandResult>>,
        }

        impl FakeRunner {
            fn with(results: impl IntoIterator<Item = CommandResult>) -> Self {
                Self {
                    calls: Mutex::new(Vec::new()),
                    results: Mutex::new(results.into_iter().collect()),
                }
            }

            fn calls(&self) -> Vec<(String, Vec<String>)> {
                self.calls.lock().unwrap().clone()
            }
        }

        impl Runner for FakeRunner {
            fn run(&self, program: &str, arguments: &[String]) -> Result<CommandResult> {
                self.calls
                    .lock()
                    .unwrap()
                    .push((program.to_owned(), arguments.to_vec()));
                Ok(self
                    .results
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(CommandResult {
                        success: true,
                        stdout: String::new(),
                        stderr: String::new(),
                    }))
            }
        }

        fn ok(stdout: &str) -> CommandResult {
            CommandResult {
                success: true,
                stdout: stdout.to_owned(),
                stderr: String::new(),
            }
        }

        fn failed(stderr: &str) -> CommandResult {
            CommandResult {
                success: false,
                stdout: String::new(),
                stderr: stderr.to_owned(),
            }
        }

        #[test]
        fn unit_paths_follow_the_scope_and_xdg() {
            let home = Path::new("/home/ada");
            assert_eq!(
                unit_path_for(Scope::User, Some(Path::new("/x/config")), Some(home)).unwrap(),
                PathBuf::from("/x/config/systemd/user/neha-computer.service")
            );
            assert_eq!(
                unit_path_for(Scope::User, Some(Path::new("relative")), Some(home)).unwrap(),
                PathBuf::from("/home/ada/.config/systemd/user/neha-computer.service")
            );
            assert_eq!(
                unit_path_for(Scope::User, None, Some(home)).unwrap(),
                PathBuf::from("/home/ada/.config/systemd/user/neha-computer.service")
            );
            assert!(unit_path_for(Scope::User, None, None).is_err());
            assert_eq!(
                unit_path_for(Scope::System, Some(Path::new("/x/config")), Some(home)).unwrap(),
                PathBuf::from("/etc/systemd/system/neha-computer.service")
            );
        }

        #[test]
        fn exec_start_quotes_every_argument_and_escapes_systemd_expansion() {
            assert_eq!(
                systemd_quote(r#"a b "q" \c %h $HOME"#).unwrap(),
                r#""a b \"q\" \\c %%h $$HOME""#
            );
            assert!(systemd_quote("line\nbreak").is_err());
            assert_eq!(
                systemd_environment("NEHA_COMPUTER_HOME", "/srv/neha $HOME %h").unwrap(),
                r#""NEHA_COMPUTER_HOME=/srv/neha $HOME %%h""#
            );
            assert!(systemd_environment("bad name", "/x").is_err());
        }

        #[test]
        fn install_renders_a_user_unit_with_pinned_config_and_workspace() {
            let unit = render_unit(&UnitSpec {
                scope: Scope::User,
                executable: Path::new("/opt/neha/bin/neha"),
                space: Some("https://neha.example.com"),
                workspace: Some(Path::new("/srv/work space")),
                config_directory: Path::new("/home/ada/.config/neha"),
                account: None,
            })
            .unwrap();
            assert!(unit.contains("WantedBy=default.target"));
            assert!(!unit.contains("User="));
            assert!(unit.contains("Restart=on-failure"));
            assert!(unit.contains("RestartSec=5"));
            assert!(unit.contains(r#"Environment="NEHA_COMPUTER_HOME=/home/ada/.config/neha""#));
            assert!(unit.contains(
                r#"ExecStart="/opt/neha/bin/neha" "computer" "run" "--space" "https://neha.example.com" "--workspace" "/srv/work space""#
            ));
        }

        #[test]
        fn install_renders_a_system_unit_for_the_pairing_account() {
            let unit = render_unit(&UnitSpec {
                scope: Scope::System,
                executable: Path::new("/usr/local/bin/neha"),
                space: None,
                workspace: None,
                config_directory: Path::new("/home/ada/.config/neha"),
                account: Some("ada"),
            })
            .unwrap();
            assert!(unit.contains("WantedBy=multi-user.target"));
            assert!(unit.contains("User=ada\n"));
            assert!(unit.contains(r#"ExecStart="/usr/local/bin/neha" "computer" "run""#));
            assert!(!unit.contains("--space"));
            assert!(!unit.contains("--workspace"));
        }

        #[test]
        fn install_escapes_special_characters_in_every_pinned_value() {
            let unit = render_unit(&UnitSpec {
                scope: Scope::User,
                executable: Path::new("/opt/neha $HOME %h/neha"),
                space: Some("https://neha.example.com"),
                workspace: Some(Path::new(r#"/srv/work space "quoted" $HOME %h"#)),
                config_directory: Path::new("/home/ada/.config $HOME %h"),
                account: None,
            })
            .unwrap();
            assert!(
                unit.contains(r#"Environment="NEHA_COMPUTER_HOME=/home/ada/.config $HOME %%h""#)
            );
            assert!(unit.contains(
                r#"ExecStart="/opt/neha $$HOME %%h/neha" "computer" "run" "--space" "https://neha.example.com" "--workspace" "/srv/work space \"quoted\" $$HOME %%h""#
            ));
        }

        #[test]
        fn install_is_idempotent_and_restarts_under_the_right_manager() {
            for (scope, user_flag) in [(Scope::User, true), (Scope::System, false)] {
                let directory = tempfile::tempdir().unwrap();
                let unit_path = directory.path().join(UNIT_NAME);
                let runner = FakeRunner::default();
                install(&unit_path, "first\n", scope, &runner).unwrap();
                assert_eq!(fs::read_to_string(&unit_path).unwrap(), "first\n");
                install(&unit_path, "second\n", scope, &runner).unwrap();
                assert_eq!(fs::read_to_string(&unit_path).unwrap(), "second\n");
                let calls = runner.calls();
                let manager = |action: &[&str]| {
                    let mut arguments = if user_flag {
                        vec!["--user".to_owned()]
                    } else {
                        Vec::new()
                    };
                    arguments.extend(action.iter().map(|argument| (*argument).to_owned()));
                    ("systemctl".to_owned(), arguments)
                };
                let expected = vec![
                    manager(&["daemon-reload"]),
                    manager(&["enable", UNIT_NAME]),
                    manager(&["restart", UNIT_NAME]),
                    manager(&["daemon-reload"]),
                    manager(&["enable", UNIT_NAME]),
                    manager(&["restart", UNIT_NAME]),
                ];
                assert_eq!(calls, expected);
            }
        }

        #[test]
        fn install_replaces_a_symlinked_unit_with_a_regular_0644_file() {
            use std::os::unix::fs::symlink;

            let directory = tempfile::tempdir().unwrap();
            let unit_path = directory.path().join(UNIT_NAME);
            let target = directory.path().join("target");
            fs::write(&target, "keep\n").unwrap();
            symlink(&target, &unit_path).unwrap();
            install(&unit_path, "unit\n", Scope::User, &FakeRunner::default()).unwrap();
            let metadata = fs::symlink_metadata(&unit_path).unwrap();
            assert!(metadata.file_type().is_file());
            assert_eq!(metadata.permissions().mode() & 0o777, 0o644);
            assert_eq!(fs::read_to_string(&unit_path).unwrap(), "unit\n");
            assert_eq!(fs::read_to_string(&target).unwrap(), "keep\n");
        }

        #[test]
        fn a_failed_system_install_names_sudo_and_omitting_the_flag() {
            let directory = tempfile::tempdir().unwrap();
            let runner = FakeRunner::with([failed("Permission denied")]);
            let error = install(
                &directory.path().join(UNIT_NAME),
                "unit\n",
                Scope::System,
                &runner,
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("sudo"), "{error}");
            assert!(error.contains("omit --system"), "{error}");
        }

        #[test]
        fn uninstall_disables_then_removes_and_reloads() {
            let directory = tempfile::tempdir().unwrap();
            let unit_path = directory.path().join(UNIT_NAME);
            fs::write(&unit_path, "unit\n").unwrap();
            let runner = FakeRunner::default();
            uninstall(&unit_path, Scope::User, &runner).unwrap();
            assert!(!unit_path.exists());
            assert_eq!(
                runner.calls(),
                vec![
                    (
                        "systemctl".to_owned(),
                        vec![
                            "--user".to_owned(),
                            "disable".to_owned(),
                            "--now".to_owned(),
                            UNIT_NAME.to_owned()
                        ]
                    ),
                    (
                        "systemctl".to_owned(),
                        vec!["--user".to_owned(), "daemon-reload".to_owned()]
                    ),
                ]
            );
        }

        #[test]
        fn status_parses_properties_in_any_order_and_reports_failure() {
            let directory = tempfile::tempdir().unwrap();
            let unit_path = directory.path().join(UNIT_NAME);
            fs::write(&unit_path, "unit\n").unwrap();
            let runner = FakeRunner::with([
                ok(
                    "SubState=running\nActiveState=active\nLoadState=loaded\nUnitFileState=enabled\nResult=success\nExecMainStatus=0\nExecMainCode=exited\nNRestarts=2\nMainPID=4321\n",
                ),
                ok("Linger=no\n"),
            ]);
            let running = status(Scope::User, &unit_path, Some("ada"), &runner).unwrap();
            assert_eq!(running.active_state.as_deref(), Some("active"));
            assert_eq!(running.sub_state.as_deref(), Some("running"));
            assert_eq!(running.enabled, Some(true));
            assert_eq!(running.n_restarts, Some(2));
            assert_eq!(running.main_pid, Some(4321));
            assert_eq!(running.linger, Some(false));
            assert!(running.summary.contains("active (running)"));
            assert_eq!(running.version, 1);

            let failed_runner = FakeRunner::with([ok(
                "LoadState=loaded\nActiveState=failed\nSubState=failed\nUnitFileState=disabled\nResult=exit-code\nExecMainStatus=1\nExecMainCode=exited\nNRestarts=0\nMainPID=0\n",
            )]);
            let failed = status(Scope::User, &unit_path, None, &failed_runner).unwrap();
            assert_eq!(failed.active_state.as_deref(), Some("failed"));
            assert_eq!(failed.exec_main_status, Some(1));
            assert_eq!(failed.result.as_deref(), Some("exit-code"));
            assert_eq!(failed.enabled, Some(false));

            let not_loaded_runner = FakeRunner::with([ok(
                "LoadState=not-found\nActiveState=inactive\nSubState=dead\n",
            )]);
            let not_loaded = status(Scope::User, &unit_path, None, &not_loaded_runner).unwrap();
            assert!(
                not_loaded.summary.contains("service install"),
                "{}",
                not_loaded.summary
            );
            let system_not_loaded = status(
                Scope::System,
                &unit_path,
                None,
                &FakeRunner::with([ok("LoadState=not-found\n")]),
            )
            .unwrap();
            assert!(
                system_not_loaded
                    .summary
                    .contains("neha computer service install --system"),
                "{}",
                system_not_loaded.summary
            );
        }

        #[test]
        fn status_of_a_missing_unit_does_not_require_systemd() {
            let directory = tempfile::tempdir().unwrap();
            let runner = FakeRunner::default();
            let status = status(
                Scope::User,
                &directory.path().join(UNIT_NAME),
                Some("ada"),
                &runner,
            )
            .unwrap();
            assert!(!status.installed);
            assert_eq!(status.summary, "not installed");
            assert!(runner.calls().is_empty());
        }

        #[test]
        fn start_requires_an_installed_unit() {
            let directory = tempfile::tempdir().unwrap();
            let unit_path = directory.path().join(UNIT_NAME);
            let runner = FakeRunner::default();
            let error = control(&unit_path, Scope::User, "start", &runner)
                .unwrap_err()
                .to_string();
            assert!(error.contains("not installed"), "{error}");
            assert!(runner.calls().is_empty());

            fs::write(&unit_path, "unit\n").unwrap();
            control(&unit_path, Scope::User, "start", &runner).unwrap();
            assert_eq!(
                runner.calls(),
                vec![(
                    "systemctl".to_owned(),
                    vec![
                        "--user".to_owned(),
                        "start".to_owned(),
                        UNIT_NAME.to_owned()
                    ]
                )]
            );
        }

        #[test]
        fn linger_reads_only_the_linger_property() {
            let runner = FakeRunner::with([ok("Linger=yes\n")]);
            assert_eq!(linger_of(&runner, Some("ada")), Some(true));
            let runner = FakeRunner::with([failed("no bus")]);
            assert_eq!(linger_of(&runner, Some("ada")), None);
            assert_eq!(linger_of(&runner, None), None);
        }

        #[test]
        fn install_refuses_a_missing_or_unmatched_saved_pairing() {
            let directory = tempfile::tempdir().unwrap();
            let config = directory.path().join("config");
            fs::create_dir_all(&config).unwrap();
            let home = directory.path().join("home");
            fs::create_dir_all(&home).unwrap();
            let error = crate::computer::validate_service_pairing(
                &config,
                Some(&home),
                Some("https://a.example.com"),
                None,
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("neha computer pair"), "{error}");

            let workspace = directory.path().join("workspace");
            fs::create_dir_all(&workspace).unwrap();
            fs::write(
                config.join("computer.json"),
                serde_json::json!({
                    "version": 2,
                    "spaces": [{
                        "space_key": "https://a.example.com",
                        "space_url": "https://a.example.com",
                        "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
                        "token": "machine-token",
                        "workspace": workspace,
                    }]
                })
                .to_string(),
            )
            .unwrap();
            let canonical = crate::computer::validate_service_pairing(
                &config,
                Some(&home),
                Some("https://a.example.com"),
                Some(&workspace),
            )
            .unwrap();
            assert_eq!(canonical, Some(fs::canonicalize(&workspace).unwrap()));

            let error = crate::computer::validate_service_pairing(
                &config,
                Some(&home),
                Some("https://b.example.com"),
                None,
            )
            .unwrap_err()
            .to_string();
            assert!(
                error.contains("no Local Computer pairing matches"),
                "{error}"
            );
        }

        #[test]
        fn account_names_and_control_characters_are_refused() {
            assert!(validate_account("ada").is_ok());
            assert!(validate_account("_build-1").is_ok());
            assert!(validate_account("root\n").is_err());
            assert!(validate_account("1ada").is_err());
            assert!(systemd_quote("bad\u{7f}").is_err());
        }
    }
}

#[cfg(test)]
mod parse_tests {
    use clap::Parser as _;

    use super::ServiceCommand;
    use crate::cli::computer::ComputerCommand;
    use crate::cli::{Cli, Top};

    fn parsed(arguments: &[&str]) -> ServiceCommand {
        match Cli::try_parse_from(arguments).unwrap().command {
            Top::Computer {
                command: ComputerCommand::Service { command },
            } => command,
            _ => panic!("expected a computer service command"),
        }
    }

    #[test]
    fn the_service_commands_parse_their_options() {
        match parsed(&[
            "neha",
            "computer",
            "service",
            "install",
            "--space",
            "https://neha.example.com",
            "--workspace",
            "/srv/neha",
            "--system",
        ]) {
            ServiceCommand::Install {
                space,
                workspace,
                system,
            } => {
                assert_eq!(space.as_deref(), Some("https://neha.example.com"));
                assert_eq!(
                    workspace.as_deref(),
                    Some(std::path::Path::new("/srv/neha"))
                );
                assert!(system);
            }
            _ => panic!("expected service install"),
        }
        match parsed(&["neha", "computer", "service", "status", "--json"]) {
            ServiceCommand::Status { system, json } => {
                assert!(!system);
                assert!(json);
            }
            _ => panic!("expected service status"),
        }
        match parsed(&["neha", "computer", "service", "uninstall", "--system"]) {
            ServiceCommand::Uninstall { system } => assert!(system),
            _ => panic!("expected service uninstall"),
        }
    }
}
