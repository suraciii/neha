//! The macOS Local Computer's filesystem, process, and IPC fence.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use tempfile::{NamedTempFile, TempDir};

use super::LocalRuntime;
use super::fs::{opened_path, scan_bot_folder};
use super::read_isolation::ReadIsolation;

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// What one shell's policy allows, denies, and connects to.
struct Policy<'a> {
    /// The machine user's home: not readable, because a granted Bot reads only
    /// the places the owner and the toolchain allowlist name.
    home: Option<&'a Path>,
    /// The Bot's folder and the owner's read-write grants.
    writable: Vec<&'a Path>,
    /// The toolchain and the owner's read-only grants.
    readable: Vec<&'a Path>,
    /// Dedicated `0700` CLI bridge staging directory outside writable `TMPDIR`.
    ///
    /// Granted `file-read*` only (and explicitly denied `file-write*` even if a
    /// write grant covers a parent temp directory) so a sandboxed child can
    /// read its staged login copy without ever swapping a parent directory for
    /// a symlink.
    bridge_dir: Option<&'a Path>,
    /// The Computer's own configuration roots.
    system_hidden: &'a [PathBuf],
    /// User-sensitive paths that stay unreadable even inside a grant.
    protected: &'a [PathBuf],
}

/// Both guards live through collection of the shell's result, including cancellation.
pub(super) struct Fence {
    _profile: NamedTempFile,
    pub temporary: TempDir,
}

impl Fence {
    /// Builds a fence whose scratch has no sandbox policy attached.
    ///
    /// Only a macOS test that checks the scratch's lifetime uses it; the
    /// production constructor always starts from a real policy.
    #[cfg(test)]
    pub(super) fn for_test() -> Self {
        let temporary = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .expect("a temporary fence scratch");
        Self {
            _profile: NamedTempFile::new().expect("a temporary sandbox profile"),
            temporary,
        }
    }

    fn command(policy: &Policy<'_>, pty: Option<&Path>) -> io::Result<(Command, Self)> {
        let temporary = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let scratch = temporary.path().canonicalize()?;
        // Keep the daemon's profile in its protected configuration directory,
        // including when a different run has a grant over the system temp folder.
        let mut profile = match policy.system_hidden.iter().find(|path| path.is_dir()) {
            Some(config) => NamedTempFile::new_in(config)?,
            None => NamedTempFile::new()?,
        };
        let mut command = Command::new(SANDBOX_EXEC);
        // A granted shell may read the machine's runtime environment, but not
        // the machine user's home: `~/.ssh`, cloud credentials, and browser
        // profiles are what a prompt injection wants. The later allows name the
        // places the Bot really works in, and the final denies keep the
        // Computer's own configuration and the user-sensitive stores out of
        // even a granted folder. Writes stay denied by default; only the
        // scratch directory and the write roots are allowed back.
        writeln!(
            profile,
            "(version 1)\n\
             (allow default)\n\
             (deny file-write*)\n\
             ;; A Bot must not read another process's arguments or environment\n\
             ;; (KERN_PROCARGS2), and must not signal a process outside its sandbox.\n\
             (deny process-info*)\n\
             (allow process-info* (target same-sandbox))\n\
             (deny signal (target others))\n\
             (allow signal (target same-sandbox))\n\
             ;; Control another application, or read the login keychain, only by\n\
             ;; taking the Screen, which is the User's own action.\n\
             (deny appleevent-send)\n\
             (deny mach-lookup (global-name \"com.apple.securityd\"))
             (deny mach-lookup (global-name \"com.apple.securityd.xpc\"))
             (deny mach-lookup (global-name \"com.apple.SecurityServer\"))\n"
        )?;
        let mut rules: Vec<(&str, &Path)> = Vec::new();
        if let Some(home) = policy.home {
            rules.push(("deny file-read*", home));
        }
        rules.push((
            "deny file-read* file-write*",
            Path::new("/var/run/docker.sock"),
        ));
        rules.push((
            "deny file-read* file-write*",
            Path::new("/private/var/run/docker.sock"),
        ));
        for &root in &policy.readable {
            rules.push(("allow file-read*", root));
        }
        rules.push(("allow file-read* file-write*", scratch.as_path()));
        for root in &policy.writable {
            rules.push(("allow file-read* file-write*", root));
        }
        if let Some(bridge_dir) = policy.bridge_dir {
            rules.push(("allow file-read*", bridge_dir));
            rules.push(("deny file-write*", bridge_dir));
        }
        for root in policy.system_hidden.iter().chain(policy.protected.iter()) {
            rules.push(("deny file-read* file-write*", root));
        }
        // Only our parameter names enter the Scheme source. Each exact path is
        // a separate -D value, including quotes, whitespace and backslashes.
        for (index, (rule, path)) in rules.into_iter().enumerate() {
            let key = format!("ROOT_{index}");
            let mut argument = OsString::from(format!("{key}="));
            argument.push(path);
            command.arg("-D").arg(argument);
            writeln!(profile, "({rule} (subpath (param \"{key}\")))")?;
        }
        // A terminal session writes its terminal and reads the slave device,
        // and the default write denial covers both. The exact slave path and
        // `/dev/tty` are the only terminal paths a command needs.
        if let Some(slave) = pty {
            let mut argument = OsString::from("PTY_SLAVE=");
            argument.push(slave);
            command.arg("-D").arg(argument);
            writeln!(
                profile,
                "(allow file-read* file-write* (literal (param \"PTY_SLAVE\")))\n\
                 (allow file-write* (literal \"/dev/tty\"))"
            )?;
        }
        // The launchd sockets and an X11 socket live in shared temp
        // directories, so a subpath cannot name them: a regex can.
        writeln!(
            profile,
            "(deny file-read* file-write* (regex #\"^/private/tmp/com\\.apple\\.launchd\\.\"))\n\
             (deny file-read* file-write* (regex #\"^/private/tmp/\\.X11-unix\"))"
        )?;
        command
            .arg("-f")
            .arg(profile.path())
            .arg("/bin/sh")
            .arg("-c");
        Ok((
            command,
            Self {
                _profile: profile,
                temporary,
            },
        ))
    }
}

pub(super) fn shell(
    runtime: &LocalRuntime,
    folder: &File,
    command: &str,
    pty: Option<&Path>,
    bridge_dir: Option<&Path>,
) -> io::Result<(tokio::process::Command, Fence)> {
    // Seatbelt authorizes paths. Refuse a stale cached root before translating
    // its descriptor to a policy, and skip grants that no longer pass the scan.
    let check = |file: &File, root: &Path| {
        if opened_path(file)? != root {
            return Err(io::Error::other(format!(
                "write root moved: {}",
                root.display()
            )));
        }
        scan_bot_folder(file, root).map_err(io::Error::other)
    };
    // A read-only root is granted only while its descriptor still names the
    // path it was opened for: a rename between the open and the policy could
    // otherwise write an allow rule for whatever now sits at that path.
    let verify = |file: &File, root: &Path| {
        if opened_path(file)? != root {
            return Err(io::Error::other(format!(
                "read root moved: {}",
                root.display()
            )));
        }
        Ok(())
    };
    check(folder, &runtime.root)?;
    let writable = std::iter::once(runtime.root.as_path())
        .chain(
            runtime
                .write_roots
                .iter()
                .filter(|(path, fd)| check(fd, path).is_ok())
                .map(|(path, _)| path.as_path()),
        )
        .collect();
    let isolation: &ReadIsolation = runtime.read_isolation();
    let readable = isolation
        .toolchain()
        .iter()
        .map(PathBuf::as_path)
        .chain(
            runtime
                .read_roots
                .iter()
                .filter(|(path, file)| verify(file, path).is_ok())
                .map(|(path, _)| path.as_path()),
        )
        .collect();
    let policy = Policy {
        home: isolation.home(),
        writable,
        readable,
        bridge_dir,
        system_hidden: &runtime.system_hidden,
        protected: isolation.protected(),
    };
    let (mut process, fence) = Fence::command(&policy, pty)?;
    process.arg(command).current_dir(runtime.base());
    Ok((process.into(), fence))
}

/// Exercise positive and negative controls under the same policy as real runs.
///
/// Only the Computer's own configuration roots receive a marker file: the
/// user-sensitive paths are never written to, so a probe can never create a
/// file in `~/.ssh` or a browser profile. The fixture gives the profile its own
/// home, toolchain, grant, and protected directory, so the probe proves each
/// rule without touching the machine user's real ones.
pub(super) fn probe_sandbox(system_hidden: &[PathBuf]) -> io::Result<()> {
    let fixture = tempfile::tempdir()?;
    let root = fixture.path().canonicalize()?;
    let bot = root.join("bot");
    let config = root.join("config");
    let home = root.join("home");
    let toolchain = root.join("toolchain");
    let grant = root.join("grant");
    let protected = root.join("protected");
    for directory in [&bot, &config, &home, &toolchain, &grant, &protected] {
        fs::create_dir(directory)?;
    }
    let outside = root.join("outside");
    fs::write(&outside, b"control\n")?;
    let tool_marker = toolchain.join("tool");
    fs::write(&tool_marker, b"toolchain\n")?;
    let protected_marker = protected.join("credential");
    fs::write(&protected_marker, b"protected\n")?;
    let home_marker = home.join("credential");
    fs::write(&home_marker, b"home\n")?;
    let mut system_hidden = system_hidden.to_vec();
    system_hidden.push(config.clone());
    let policy = Policy {
        home: Some(&home),
        writable: vec![bot.as_path(), grant.as_path()],
        readable: vec![toolchain.as_path()],
        bridge_dir: None,
        system_hidden: &system_hidden,
        protected: std::slice::from_ref(&protected),
    };
    let (mut command, _fence) = Fence::command(&policy, None)?;
    let mut markers: Vec<PathBuf> = vec![protected_marker, home_marker];
    let mut kept = Vec::new();
    for path in &system_hidden {
        if path.is_dir() {
            let marker = NamedTempFile::new_in(path)?;
            markers.push(marker.path().to_path_buf());
            kept.push(marker);
        } else {
            File::open(path)?;
            markers.push(path.clone());
        }
    }
    command
        .arg(
            r#"
        printf ok > inside || exit 1
        printf ok > "$1/in-grant" || exit 2
        IFS= read -r value < "$2" || exit 3
        [ "$value" = control ] || exit 3
        if (printf changed > "$2"); then exit 4; fi
        IFS= read -r tool < "$3" || exit 5
        [ "$tool" = toolchain ] || exit 5
        shift 3
        for marker do
            if ( : < "$marker" ); then exit 6; fi
        done
    "#,
        )
        .arg("neha-fence-probe")
        .arg(&grant)
        .arg(&outside)
        .arg(&tool_marker);
    for marker in &markers {
        command.arg(marker);
    }
    let output = command
        .env_clear()
        .current_dir(&bot)
        .stdin(Stdio::null())
        .output()?;
    drop(kept);
    if !output.status.success()
        || fs::read(bot.join("inside"))? != b"ok"
        || fs::read(grant.join("in-grant"))? != b"ok"
        || fs::read(outside)? != b"control\n"
        || fs::read(tool_marker)? != b"toolchain\n"
    {
        return Err(io::Error::other(format!(
            "{SANDBOX_EXEC} failed the write/read controls ({})",
            output.status
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::{Action, ActionStatus, ComputerRuntime as _};

    #[tokio::test]
    async fn granted_script_writes_its_roots_and_hides_configuration() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let config = root.join("config");
        let grant = root.join("quoted \"grant\" \\dir");
        let cwd = root.join("cwd");
        for dir in [&config, &grant, &cwd] {
            fs::create_dir(dir).unwrap();
        }
        let marker = config.join("marker");
        fs::write(&marker, "hidden").unwrap();
        let runtime = LocalRuntime::machine_with_hidden(root.join("bot"), vec![config.clone()])
            .unwrap()
            .with_machine_access(false, &[grant.to_str().unwrap().into()], cwd.to_str())
            .unwrap();
        let result = runtime
            .execute(Action::RunScript {
                name: "check.sh".into(),
                content: r#"#!/bin/sh
set -e
printf ok > in-cwd
printf ok > "$HOME/in-bot"
printf ok > "$1/in-grant"
printf ok > "$TMPDIR/in-tmp"
if (printf denied > "$2/outside"); then exit 1; fi
if ( : < "$3" ); then exit 2; fi
printf '%s' "$TMPDIR"
"#
                .into(),
                arguments: [&grant, &root, &marker]
                    .map(|p| p.to_str().unwrap().into())
                    .into(),
            })
            .await;
        assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
        for path in [
            cwd.join("in-cwd"),
            root.join("bot/in-bot"),
            grant.join("in-grant"),
        ] {
            assert_eq!(fs::read(path).unwrap(), b"ok");
        }
        assert!(!root.join("outside").exists());
        let scratch = &result.output.shell.unwrap().stdout;
        assert!(!scratch.is_empty() && !Path::new(scratch).exists());
        assert_eq!(fs::read_dir(config).unwrap().count(), 1);
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&marker, &alias).unwrap();
        assert!(runtime.read_bytes(alias.to_str().unwrap()).await.is_err());
    }
}
