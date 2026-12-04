//! The macOS Local Computer's filesystem fence.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use tempfile::{NamedTempFile, TempDir};

use super::LocalRuntime;
use super::fs::{opened_path, scan_bot_folder};

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Both guards live through collection of the shell's result, including cancellation.
pub(super) struct Fence {
    _profile: NamedTempFile,
    pub temporary: TempDir,
}

impl Fence {
    fn command<'a>(
        writable: impl Iterator<Item = &'a Path>,
        hidden: &[PathBuf],
        denied: &[PathBuf],
    ) -> io::Result<(Command, Self)> {
        let temporary = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let scratch = temporary.path().canonicalize()?;
        // Keep the daemon's profile in its protected configuration directory,
        // including when a different run has a grant over the system temp folder.
        let mut profile = match hidden.iter().find(|path| path.is_dir()) {
            Some(config) => NamedTempFile::new_in(config)?,
            None => NamedTempFile::new()?,
        };
        let mut command = Command::new(SANDBOX_EXEC);
        writeln!(profile, "(version 1)\n(allow default)\n(deny file-write*)")?;
        // Only our parameter names enter the Scheme source. Each exact path is
        // a separate -D value, including quotes, whitespace and backslashes.
        let rules = [("allow file-write*", scratch.as_path())]
            .into_iter()
            .chain(writable.map(|p| ("allow file-write*", p)))
            .chain(
                hidden
                    .iter()
                    .chain(denied)
                    .map(|p| ("deny file-read* file-write*", p.as_path())),
            );
        for (index, (rule, path)) in rules.enumerate() {
            let key = format!("ROOT_{index}");
            let mut argument = OsString::from(format!("{key}="));
            argument.push(path);
            command.arg("-D").arg(argument);
            writeln!(profile, "({rule} (subpath (param \"{key}\")))")?;
        }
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
    check(folder, &runtime.root)?;
    let grants = runtime
        .write_roots
        .iter()
        .filter(|(path, fd)| check(fd, path).is_ok())
        .map(|(path, _)| path.as_path());
    let writable = std::iter::once(runtime.root.as_path()).chain(grants);
    let (mut process, fence) = Fence::command(writable, &runtime.hidden, &runtime.denied)?;
    process.arg(command).current_dir(runtime.base());
    Ok((process.into(), fence))
}

/// Exercise positive and negative controls under the same policy as real runs.
/// Use a private marker so no credential contents enter output or diagnostics.
pub(super) fn probe_sandbox(hidden: &[PathBuf]) -> io::Result<()> {
    let fixture = tempfile::tempdir()?;
    let root = fixture.path().canonicalize()?;
    let bot = root.join("bot");
    let config = root.join("config");
    fs::create_dir(&bot)?;
    fs::create_dir(&config)?;
    let outside = root.join("outside");
    fs::write(&outside, b"control\n")?;
    let mut hidden = hidden.to_vec();
    hidden.push(config);
    let mut markers = Vec::new();
    let (mut command, _fence) = Fence::command(std::iter::once(bot.as_path()), &hidden, &[])?;
    command
        .arg(
            r#"
        printf ok > inside || exit 1
        IFS= read -r value < "$1" || exit 2
        [ "$value" = control ] || exit 2
        if (printf changed > "$1"); then exit 3; fi
        shift
        for marker do
            if ( : < "$marker" ); then exit 4; fi
        done
    "#,
        )
        .arg("neha-fence-probe")
        .arg(&outside);
    for path in &hidden {
        if path.is_dir() {
            let marker = NamedTempFile::new_in(path)?;
            command.arg(marker.path());
            markers.push(marker);
        } else {
            File::open(path)?;
            command.arg(path);
        }
    }
    let output = command
        .env_clear()
        .current_dir(&bot)
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success()
        || fs::read(bot.join("inside"))? != b"ok"
        || fs::read(outside)? != b"control\n"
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
