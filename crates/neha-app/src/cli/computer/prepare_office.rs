//! `neha computer prepare-office`: the managed office Python runtime for a
//! machine that serves `neha computer run` without the desktop app.
//!
//! The desktop app prepares `<machine_home>/.neha/runtime/` in the background
//! with its own verified `uv`. This command prepares the same layout with the
//! `uv` on the user's `PATH`, which is never downloaded or bundled here: it
//! installs the manifest's managed Python under `runtime/python/`, builds the
//! isolated `runtime/office/` environment in a staging directory, installs
//! every manifest package as a binary wheel, smoke-imports them, writes the
//! receipt the Rust probe checks, and publishes the environment with a
//! directory rename so a failed run leaves an existing good environment alone.
//! The environment gets the same `sitecustomize.py` as the desktop app's, so
//! chart scripts run headless with CJK font defaults on both.
//! The same fail-closed `office_python` probe then verifies the result. The
//! document engine (LibreOffice and Poppler) is a separate concern this
//! command never touches.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use neha_computer::local::machine_home;
use neha_computer::local::office_runtime::{
    MANAGED_PYTHON_DIR, OFFICE_RUNTIME_DIR, RECEIPT_FILE, RUNTIME_DIR, office_python,
    office_runtime_enabled,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// The package manifest the desktop app shares, read at build time so the
/// digest in every receipt names exactly these bytes.
const MANIFEST: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../eng/office-runtime/manifest-v1.json"
));

/// The chart defaults of the isolated environment, the one asset the desktop
/// app installs too: `MPLBACKEND=Agg` unless the caller set a backend, and the
/// CJK font list matplotlib gets only once a script imports it.
const SITECUSTOMIZE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../eng/office-runtime/sitecustomize.py"
));

/// The file the environment imports at every start.
const SITECUSTOMIZE_FILE: &str = "sitecustomize.py";

/// The oldest `uv` this command works with. `uv python install` grew
/// `--no-bin` and `--no-registry` in 0.8.0; without them it would put a
/// `python3.x` executable on the user's `PATH` and register the interpreter
/// with the Windows registry.
const MINIMUM_UV: Version = Version(0, 8, 0);

/// The receipt schema the Rust probe and the desktop app's fast path read.
const RECEIPT_SCHEMA_VERSION: u32 = 1;

/// The largest receipt the fast path reads back, as in the Rust probe.
const MAX_RECEIPT_BYTES: u64 = 64 * 1024;

/// The most characters of one stderr line a failure report quotes.
const MAX_DETAIL_CHARS: usize = 300;

/// The `uv` executable, resolved through `PATH`.
const UV: &str = "uv";

/// The retries a rename gets while a scanner or a process that still holds the
/// directory answers with a transient error, and the first pause before one,
/// doubled each time as in the desktop app: 40, 80, 160, 320, 640 ms.
const RENAME_RETRIES: usize = 5;

const RENAME_BACKOFF: Duration = Duration::from_millis(40);

/// The import name of every manifest package, for the smoke import. A test
/// keeps this table complete for the embedded manifest.
const IMPORT_NAMES: &[(&str, &str)] = &[
    ("matplotlib", "matplotlib"),
    ("openpyxl", "openpyxl"),
    ("pandas", "pandas"),
    ("pillow", "PIL"),
    ("pypdf", "pypdf"),
    ("python-docx", "docx"),
    ("python-pptx", "pptx"),
    ("reportlab", "reportlab"),
];

/// The `TZ` values that make the manifest's mirrors the first choice.
const CHINA_TIME_ZONES: &[&str] = &[
    "Asia/Shanghai",
    "Asia/Chongqing",
    "Asia/Harbin",
    "Asia/Urumqi",
    "Asia/Kashgar",
    "Asia/Beijing",
    "Asia/Hong_Kong",
    "Asia/Macau",
    "PRC",
];

/// The locale variables whose language tag may name Chinese.
const LOCALE_VARIABLES: &[&str] = &["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"];

/// The manifest fields the command reads.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    schema_version: u32,
    python: ManifestPython,
    pypi: ManifestPypi,
    packages: Vec<Package>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestPython {
    version: String,
    install_mirror: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestPypi {
    mirror: String,
}

/// One pinned package; the receipt records the same list the desktop writes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Package {
    name: String,
    version: String,
}

/// The receipt the desktop installer writes once its smoke test passed.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    schema_version: u32,
    manifest_digest: String,
    python_rel_path: String,
    packages: Vec<Package>,
    verified_at: String,
}

/// A dotted `uv` version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version(u16, u16, u16);

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// A child process environment: an ordered snapshot of `KEY=value` pairs.
type Env = Vec<(OsString, OsString)>;

/// Everything the installer reads from the process; tests inject their own.
struct Prepare<'a> {
    home: &'a Path,
    env: &'a Env,
    force: bool,
    log: &'a dyn Fn(&str),
}

/// What one run verified.
#[derive(Debug, PartialEq, Eq)]
struct Prepared {
    /// Whether this run installed the environment; the fast path reports `false`.
    changed: bool,
    python: PathBuf,
    manifest_digest: String,
    packages: Vec<Package>,
    verified_at: String,
}

/// The `--json` report.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    ok: bool,
    changed: bool,
    python: String,
    manifest_digest: String,
    packages: Vec<Package>,
    verified_at: String,
}

/// The one step of `neha computer prepare-office`.
pub(super) fn run(json: bool, force: bool) -> Result<()> {
    if !office_runtime_enabled() {
        bail!(
            "NEHA_OFFICE_RUNTIME=0 turns the managed office runtime off; unset it before \
             `neha computer prepare-office` and for `neha computer run`"
        );
    }
    let Some(home) = machine_home() else {
        bail!("cannot find the machine home directory; set HOME (USERPROFILE on Windows)");
    };
    let env: Env = std::env::vars_os().collect();
    let log = |line: &str| {
        if !json {
            eprintln!("{line}");
        }
    };
    let prepared = prepare(&Prepare {
        home: &home,
        env: &env,
        force,
        log: &log,
    })?;
    if json {
        println!("{}", report_json(&prepared)?);
    } else {
        print_text(&prepared);
    }
    Ok(())
}

fn report_json(prepared: &Prepared) -> Result<String> {
    let report = Report {
        ok: true,
        changed: prepared.changed,
        python: prepared.python.to_string_lossy().into_owned(),
        manifest_digest: prepared.manifest_digest.clone(),
        packages: prepared.packages.clone(),
        verified_at: prepared.verified_at.clone(),
    };
    Ok(serde_json::to_string_pretty(&report)?)
}

fn print_text(prepared: &Prepared) {
    println!(
        "{}",
        if prepared.changed {
            "Installed the office runtime."
        } else {
            "The office runtime is ready."
        }
    );
    println!("  Python: {}", prepared.python.display());
    println!("  Manifest: {}", prepared.manifest_digest);
    let packages: Vec<String> = prepared
        .packages
        .iter()
        .map(|package| format!("{} {}", package.name, package.version))
        .collect();
    println!("  Packages: {}", packages.join(", "));
    println!("  Verified: {}", prepared.verified_at);
    println!(
        "Document preview and conversion also need the desktop app's document engine or a \
         system LibreOffice (`soffice`) with Poppler."
    );
}

/// Prepares the managed office runtime under `home`, or reports that the
/// verified environment already matches the embedded manifest.
fn prepare(input: &Prepare<'_>) -> Result<Prepared> {
    let manifest = parse_manifest(MANIFEST)?;
    let digest = manifest_digest(MANIFEST);
    let runtime = input.home.join(RUNTIME_DIR);
    let office = input.home.join(OFFICE_RUNTIME_DIR);
    let relative = python_rel_path(cfg!(windows));
    if !input.force
        && let Some(ready) = verified(input.home, &runtime, &digest, &manifest.python.version)
    {
        return Ok(ready);
    }
    require_safe_layout(input.home)?;

    let version = probe_uv(input.env)?;
    (input.log)(&format!("Using {UV} {version} from PATH"));
    let cache = runtime.join("cache").join("uv");
    let managed_python = runtime.join(MANAGED_PYTHON_DIR);
    for directory in [&runtime, &managed_python, &runtime.join("cache"), &cache] {
        create_private_dir(directory)?;
        require_real_directory(directory)?;
    }

    // The environment is built in a staging directory and swapped into place
    // only after its smoke test passed; a failure leaves the live one alone.
    let staging = staging_dir(&runtime)?;
    let staged_office = staging.path().join("office");
    let mut environment = None;
    let mut failure = None;
    for mirror in package_sources(input.env) {
        if failure.is_some() {
            let source = if mirror { "mirror" } else { "official" };
            (input.log)(&format!("Retrying with the {source} download source ..."));
        }
        let candidate = uv_env(input.env, &runtime, &manifest, mirror);
        match install_staged(&candidate, &manifest, &staged_office, relative) {
            Ok(()) => {
                environment = Some(candidate);
                break;
            }
            Err(error) => failure = Some(error),
        }
    }
    let Some(environment) = environment else {
        return Err(failure.unwrap_or_else(|| anyhow!("no package source to try")));
    };

    let python = staged_office.join(relative);
    let statement = import_statement(&manifest.packages)?;
    (input.log)("Verifying the environment ...");
    write_sitecustomize(&staged_office, &manifest.python.version)?;
    smoke_import(&environment, &python, &statement)?;
    let receipt = Receipt {
        schema_version: RECEIPT_SCHEMA_VERSION,
        manifest_digest: digest.clone(),
        python_rel_path: relative.to_owned(),
        packages: manifest.packages,
        verified_at: neha::time::Timestamp::now().to_string(),
    };
    write_receipt(&staged_office, &receipt)?;
    publish(&office, &staged_office, staging)?;
    let python =
        office_python(input.home).context("the published office environment did not verify")?;
    Ok(Prepared {
        changed: true,
        python,
        manifest_digest: digest,
        packages: receipt.packages,
        verified_at: receipt.verified_at,
    })
}

/// The verified environment when its receipt names this build's manifest and
/// it carries this build's shared chart defaults. An older CLI runtime can
/// have a valid receipt but no `sitecustomize.py`; treating it as ready would
/// make the upgrade a no-op, so the fast path requires the file's exact bytes.
fn verified(home: &Path, runtime: &Path, digest: &str, python_version: &str) -> Option<Prepared> {
    let python = office_python(home)?;
    let office = runtime.join("office");
    let receipt = read_receipt(&office.join(RECEIPT_FILE))?;
    if receipt.schema_version != RECEIPT_SCHEMA_VERSION || receipt.manifest_digest != digest {
        return None;
    }
    let sitecustomize = office
        .join(site_packages_relative(python_version, cfg!(windows)))
        .join(SITECUSTOMIZE_FILE);
    let metadata = fs::symlink_metadata(&sitecustomize).ok()?;
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.len() != SITECUSTOMIZE.len() as u64
    {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(&sitecustomize)
        .ok()?
        .take(SITECUSTOMIZE.len() as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes != SITECUSTOMIZE.as_bytes() {
        return None;
    }
    Some(Prepared {
        changed: false,
        python,
        manifest_digest: digest.to_owned(),
        packages: receipt.packages,
        verified_at: receipt.verified_at,
    })
}

/// The package sources to try, the preferred one first. A user who already
/// pointed `uv` at a mirror for both downloads gets a single attempt, since
/// the manifest's mirrors would change nothing.
fn package_sources(env: &Env) -> Vec<bool> {
    let mirror_first = prefers_mirror(env);
    let mirror_changes = env_value(env, "UV_PYTHON_INSTALL_MIRROR").is_none()
        || env_value(env, "UV_DEFAULT_INDEX").is_none();
    match (mirror_first, mirror_changes) {
        (true, true) => vec![true, false],
        (false, true) => vec![false, true],
        (first, false) => vec![first],
    }
}

/// Whether the manifest's mirrors go first: a Chinese locale, a Chinese time
/// zone, or a configured `uv` mirror for the desktop app.
fn prefers_mirror(env: &Env) -> bool {
    LOCALE_VARIABLES
        .iter()
        .any(|key| env_value(env, key).is_some_and(is_chinese_locale))
        || env_value(env, "TZ").is_some_and(|zone| {
            zone.to_str()
                .is_some_and(|zone| CHINA_TIME_ZONES.contains(&zone.trim()))
        })
        || env_value(env, "NEHA_UV_MIRROR")
            .is_some_and(|mirror| mirror.to_str().is_some_and(|m| !m.trim().is_empty()))
}

/// Whether a `LANG`-style value lists a Chinese language tag.
fn is_chinese_locale(value: &OsStr) -> bool {
    value
        .to_str()
        .is_some_and(|value| value.split(':').any(|tag| chinese_tag(tag.trim())))
}

fn chinese_tag(tag: &str) -> bool {
    tag.get(..2)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("zh"))
        && tag.get(2..).is_none_or(|rest| {
            rest.chars()
                .next()
                .is_some_and(|c| matches!(c, '-' | '_' | '.' | '@'))
        })
}

/// The interpreter path the receipt records for a platform.
fn python_rel_path(windows: bool) -> &'static str {
    if windows {
        "Scripts/python.exe"
    } else {
        "bin/python"
    }
}

/// Parses and validates the manifest fields the command uses. Package names
/// and versions become `uv pip install` arguments, so their character sets
/// are checked before anything runs.
fn parse_manifest(bytes: &[u8]) -> Result<Manifest> {
    let manifest: Manifest = serde_json::from_slice(bytes)
        .context("the embedded office runtime manifest is not valid JSON")?;
    let mut names: Vec<&str> = manifest.packages.iter().map(|p| p.name.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    let python_version = manifest
        .python
        .version
        .split_once('.')
        .is_some_and(|(major, minor)| {
            !major.is_empty()
                && !minor.is_empty()
                && major
                    .bytes()
                    .chain(minor.bytes())
                    .all(|b| b.is_ascii_digit())
        });
    let packages = names.len() == manifest.packages.len()
        && !manifest.packages.is_empty()
        && manifest
            .packages
            .iter()
            .all(|package| is_package_name(&package.name) && is_package_version(&package.version));
    if manifest.schema_version != 1
        || !python_version
        || !packages
        || manifest.python.install_mirror.trim().is_empty()
        || manifest.pypi.mirror.trim().is_empty()
    {
        bail!("the embedded office runtime manifest is invalid");
    }
    Ok(manifest)
}

/// A PyPI project name: letters, digits, `.`, `_`, and `-`, starting with a
/// letter or digit.
fn is_package_name(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// A pinned version: the characters PEP 440 allows, never a leading dash.
fn is_package_version(version: &str) -> bool {
    version
        .as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphanumeric())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
}

/// The SHA-256 of the manifest bytes, as the receipt's `manifestDigest`.
fn manifest_digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The smoke import for every manifest package, in manifest order. A package
/// without a known import name fails the run rather than weakening the check.
fn import_statement(packages: &[Package]) -> Result<String> {
    let mut modules = Vec::with_capacity(packages.len());
    for package in packages {
        let (_, module) = IMPORT_NAMES
            .iter()
            .find(|(name, _)| *name == package.name)
            .with_context(|| {
                format!(
                    "the manifest package {} has no smoke import name",
                    package.name
                )
            })?;
        modules.push(*module);
    }
    Ok(format!("import {}", modules.join(", ")))
}

fn env_value<'a>(env: &'a Env, key: &str) -> Option<&'a OsStr> {
    let index = env_index(env, key, cfg!(windows))?;
    Some(env[index].1.as_os_str())
}

fn env_set(env: &mut Env, key: &str, value: impl AsRef<OsStr>) {
    let value = value.as_ref().to_owned();
    match env_index(env, key, cfg!(windows)) {
        Some(index) => env[index].1 = value,
        None => env.push((OsString::from(key), value)),
    }
}

fn env_remove(env: &mut Env, key: &str) {
    let windows = cfg!(windows);
    env.retain(|(name, _)| !env_name_matches(name, key, windows));
}

/// The slot of `key` in `env`.
fn env_index(env: &Env, key: &str, windows: bool) -> Option<usize> {
    env.iter()
        .position(|(name, _)| env_name_matches(name, key, windows))
}

/// Whether a variable's name is `key`: exactly on POSIX, ASCII-case-
/// insensitively on Windows, where the environment itself ignores case and
/// a `Path` pushed beside the inherited `PATH` would shadow one of them.
fn env_name_matches(name: &OsStr, key: &str, windows: bool) -> bool {
    name == OsStr::new(key)
        || (windows
            && name
                .to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(key)))
}

/// The environment of every managed `uv` child process.
///
/// Which Python `uv` uses is never inherited: the managed-only preference and
/// the managed install directory under the runtime are forced, and the
/// deprecated managed-Python switches that conflict with the preference are
/// dropped. Every other variable the caller set wins; the runtime's cache
/// and, in mirror mode, the manifest's download mirrors only fill in unset
/// ones.
fn uv_env(base: &Env, runtime: &Path, manifest: &Manifest, mirror: bool) -> Env {
    let mut env = base.clone();
    env_set(&mut env, "UV_PYTHON_PREFERENCE", "only-managed");
    env_set(
        &mut env,
        "UV_PYTHON_INSTALL_DIR",
        runtime.join(MANAGED_PYTHON_DIR),
    );
    env_remove(&mut env, "UV_MANAGED_PYTHON");
    env_remove(&mut env, "UV_NO_MANAGED_PYTHON");
    // A uv.toml in the caller's working tree must not redirect the managed
    // install to another index or Python mirror.
    env_set(&mut env, "UV_NO_CONFIG", "1");
    if env_value(&env, "UV_CACHE_DIR").is_none() {
        env_set(&mut env, "UV_CACHE_DIR", runtime.join("cache").join("uv"));
    }
    if mirror {
        let defaults = [
            (
                "UV_PYTHON_INSTALL_MIRROR",
                manifest.python.install_mirror.as_str(),
            ),
            ("UV_DEFAULT_INDEX", manifest.pypi.mirror.as_str()),
        ];
        for (key, value) in defaults {
            if env_value(&env, key).is_none() {
                env_set(&mut env, key, value);
            }
        }
    }
    env_set(&mut env, "MPLBACKEND", "Agg");
    env
}

/// Runs the `uv` steps that build a staged environment: the managed Python,
/// the relocatable venv, then every package as a binary wheel.
fn install_staged(env: &Env, manifest: &Manifest, office: &Path, relative: &str) -> Result<()> {
    let install = [
        "python",
        "install",
        "--no-bin",
        "--no-registry",
        manifest.python.version.as_str(),
    ]
    .map(OsString::from);
    uv_step(&install, env, "`uv python install`")?;

    // A retry starts from an empty environment; `uv venv` would otherwise
    // refuse the directory its previous attempt left behind.
    match fs::remove_dir_all(office) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("cannot clear {}", office.display()));
        }
    }
    let mut venv: Vec<OsString> = [
        "venv",
        "--python",
        manifest.python.version.as_str(),
        "--relocatable",
    ]
    .map(OsString::from)
    .to_vec();
    venv.push(office.as_os_str().to_owned());
    uv_step(&venv, env, "`uv venv`")?;
    let python = office.join(relative);
    if !python.is_file() {
        bail!("`uv venv` did not create {relative}");
    }

    // `--only-binary :all:` refuses every source distribution, so no package's
    // build backend ever runs on the machine during the install.
    let mut pip: Vec<OsString> = ["pip", "install", "--python"].map(OsString::from).to_vec();
    pip.push(python.as_os_str().to_owned());
    pip.extend(["--only-binary", ":all:"].map(OsString::from));
    pip.extend(
        manifest
            .packages
            .iter()
            .map(|package| OsString::from(format!("{}=={}", package.name, package.version))),
    );
    uv_step(&pip, env, "`uv pip install`")
}

/// Starts `uv` from `PATH` and reads its version, refusing one too old for
/// the flags the install steps pass.
fn probe_uv(env: &Env) -> Result<Version> {
    let output =
        run_child(OsStr::new(UV), &[OsString::from("--version")], env).map_err(|error| {
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == ErrorKind::NotFound)
            {
                anyhow!(
                    "`uv` was not found on PATH; install it first \
                 (https://docs.astral.sh/uv/getting-started/installation/) and rerun this \
                 command. The Neha desktop app manages its own `uv` and needs nothing here."
                )
            } else {
                error.context("cannot start `uv --version`")
            }
        })?;
    ensure_success("`uv --version`", &output)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let version = parse_uv_version(&stdout)
        .with_context(|| format!("`uv --version` did not print a version: {stdout}"))?;
    if version < MINIMUM_UV {
        bail!(
            "uv {version} on PATH is too old; upgrade to uv {MINIMUM_UV} or newer \
             (`uv self update`) and rerun this command"
        );
    }
    Ok(version)
}

/// Parses the first line of `uv --version`: `uv 0.13.13 (x86_64-unknown-linux-gnu)`.
fn parse_uv_version(stdout: &str) -> Option<Version> {
    let mut words = stdout.lines().next()?.split_whitespace();
    if words.next()? != UV {
        return None;
    }
    let mut parts = words.next()?.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    (parts.next().is_none()).then_some(Version(major, minor, patch))
}

/// Runs the staged interpreter's smoke import of every manifest package.
fn smoke_import(env: &Env, python: &Path, statement: &str) -> Result<()> {
    let arguments = [OsString::from("-c"), OsString::from(statement)];
    let output = run_child(python.as_os_str(), &arguments, env)
        .with_context(|| format!("cannot start `{}`", python.display()))?;
    ensure_success("the office smoke import", &output)
}

fn uv_step(arguments: &[OsString], env: &Env, step: &str) -> Result<()> {
    let output = run_child(OsStr::new(UV), arguments, env)
        .with_context(|| format!("cannot start {step}"))?;
    ensure_success(step, &output)
}

/// Runs one child with exactly `env`, never the inherited environment.
fn run_child(program: &OsStr, arguments: &[OsString], env: &Env) -> Result<Output> {
    Command::new(program)
        .args(arguments)
        .env_clear()
        .envs(env.iter().cloned())
        .stdin(Stdio::null())
        .output()
        .map_err(anyhow::Error::from)
}

fn ensure_success(step: &str, output: &Output) -> Result<()> {
    if output.status.success() {
        return Ok(());
    }
    let detail = failure_detail(&output.stderr);
    match output.status.code() {
        Some(code) => bail!("{step} exited with code {code}{detail}"),
        None => bail!("{step} was terminated by a signal{detail}"),
    }
}

/// The stderr tail of a failed step: its last non-empty lines, joined for one
/// error message, or nothing when stderr was silent.
fn failure_detail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let mut kept: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        kept.push(redact(line));
        if kept.len() > 3 {
            kept.remove(0);
        }
    }
    if kept.is_empty() {
        String::new()
    } else {
        format!(": {}", kept.join(" | "))
    }
}

/// One stderr line as an error message may quote it: no control characters,
/// no credentials inside a URL, and no more than [`MAX_DETAIL_CHARS`]
/// characters.
fn redact(line: &str) -> String {
    let flattened: String = line
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut redacted = String::with_capacity(flattened.len());
    let mut rest = flattened.as_str();
    while let Some(scheme) = rest.find("://") {
        let (before, after) = rest.split_at(scheme + 3);
        redacted.push_str(before);
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        let (authority, tail) = after.split_at(end);
        match authority.rfind('@') {
            Some(user_end) => {
                redacted.push_str("***");
                redacted.push_str(&authority[user_end..]);
            }
            None => redacted.push_str(authority),
        }
        rest = tail;
    }
    redacted.push_str(rest);
    redacted.chars().take(MAX_DETAIL_CHARS).collect()
}

/// Creates a directory tree that only the machine user may enter.
fn create_private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .with_context(|| format!("cannot create {}", path.display()))
}

/// The managed roots must be real directories: the Rust probe refuses a
/// link, so a linked root would only hide the environment it holds.
fn require_real_directory(path: &Path) -> Result<()> {
    let metadata =
        fs::symlink_metadata(path).with_context(|| format!("cannot inspect {}", path.display()))?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        bail!("{} must be a real directory, not a link", path.display());
    }
    Ok(())
}

/// Every directory under the machine home this command creates or replaces,
/// outermost first.
fn managed_directories(home: &Path) -> impl Iterator<Item = PathBuf> {
    let runtime = home.join(RUNTIME_DIR);
    [
        home.join(".neha"),
        runtime.clone(),
        runtime.join(MANAGED_PYTHON_DIR),
        runtime.join("cache"),
        runtime.join("cache").join("uv"),
        home.join(OFFICE_RUNTIME_DIR),
    ]
    .into_iter()
}

/// Refuses, before the first directory is created, a layout the Rust probe
/// would later hide: every managed directory that already exists must be a
/// real directory resolving to its own place under the machine home, never a
/// link into it or out of it. A directory that does not exist yet is fine.
fn require_safe_layout(home: &Path) -> Result<()> {
    let canonical_home =
        fs::canonicalize(home).with_context(|| format!("cannot resolve {}", home.display()))?;
    for directory in managed_directories(home) {
        match fs::symlink_metadata(&directory) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
            Ok(_) => bail!(
                "{} must be a real directory, not a link",
                directory.display()
            ),
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("cannot inspect {}", directory.display()));
            }
        }
        let canonical = fs::canonicalize(&directory)
            .with_context(|| format!("cannot resolve {}", directory.display()))?;
        let relative = directory
            .strip_prefix(home)
            .expect("every managed directory is under home");
        if canonical != canonical_home.join(relative) {
            bail!(
                "{} must resolve inside the machine home {}",
                directory.display(),
                home.display()
            );
        }
    }
    Ok(())
}

/// A private staging directory under the runtime, removed when dropped.
fn staging_dir(runtime: &Path) -> Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(".office-staging-")
        .tempdir_in(runtime)
        .with_context(|| {
            format!(
                "cannot create a staging directory under {}",
                runtime.display()
            )
        })
}

/// Writes a file readable by the machine user only, through a rename so a
/// reader never sees a partial document.
fn write_private_file(directory: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let path = directory.join(name);
    let mut file = tempfile::Builder::new()
        .prefix(".runtime-")
        .tempfile_in(directory)
        .with_context(|| format!("cannot create {name} in {}", directory.display()))?;
    file.write_all(bytes)?;
    file.persist(&path)
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

/// Writes the receipt beside the staged interpreter.
fn write_receipt(office: &Path, receipt: &Receipt) -> Result<()> {
    let mut document = serde_json::to_string_pretty(receipt)?;
    document.push('\n');
    write_private_file(office, RECEIPT_FILE, document.as_bytes())
}

/// The `site-packages` directory of a venv `uv venv` built for a
/// `major.minor` interpreter, as the desktop app locates it too.
fn site_packages_relative(python_version: &str, windows: bool) -> PathBuf {
    if windows {
        Path::new("Lib").join("site-packages")
    } else {
        Path::new("lib")
            .join(format!("python{python_version}"))
            .join("site-packages")
    }
}

/// Writes the shared chart defaults into the staged environment before its
/// smoke import, as the desktop app does, so the smoke test and every later
/// script run with them.
fn write_sitecustomize(office: &Path, python_version: &str) -> Result<()> {
    let site_packages = office.join(site_packages_relative(python_version, cfg!(windows)));
    require_real_directory(&site_packages)
        .with_context(|| format!("`uv venv` created no {}", site_packages.display()))?;
    write_private_file(&site_packages, SITECUSTOMIZE_FILE, SITECUSTOMIZE.as_bytes())
}

/// Reads the receipt only as a small regular file, as the Rust probe does.
fn read_receipt(path: &Path) -> Option<Receipt> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_file() || metadata.len() > MAX_RECEIPT_BYTES {
        return None;
    }
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_RECEIPT_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    serde_json::from_str(&text).ok()
}

/// One rename step of [`publish`], which tests replace to fail a chosen step.
type Rename<'a> = &'a dyn Fn(&Path, &Path) -> io::Result<()>;

/// Swaps the staged environment into place. The live environment moves into
/// the staging directory first and is restored when the publish fails, so
/// the machine never ends up without the one it had. When even the restore
/// fails, the staging directory is kept and the error names where the
/// previous environment stayed; in every other case its drop removes
/// whatever is no longer live.
fn publish(office: &Path, staged: &Path, staging: tempfile::TempDir) -> Result<()> {
    publish_with(office, staged, staging, &rename_with_retry)
}

fn publish_with(
    office: &Path,
    staged: &Path,
    staging: tempfile::TempDir,
    rename: Rename<'_>,
) -> Result<()> {
    let mut pause = |attempt: usize| thread::sleep(backoff(attempt));
    let previous = staging.path().join("previous-office");
    let had_previous = match rename_retrying(rename, office, &previous, &mut pause) {
        Ok(()) => true,
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => {
            return Err(error).context(format!(
                "cannot move the existing office environment aside; stop every process using \
                 it (for example `neha computer run`) and retry: {}",
                office.display()
            ));
        }
    };
    if let Err(error) = rename_retrying(rename, staged, office, &mut pause) {
        if had_previous && let Err(restore) = rename_retrying(rename, &previous, office, &mut pause)
        {
            let kept = staging.keep();
            bail!(
                "cannot publish the new office environment ({error}) and cannot restore the \
                 previous one ({restore}); the previous one is kept at {}",
                kept.join("previous-office").display()
            );
        }
        drop(staging);
        return Err(error).context(format!(
            "cannot publish the new office environment at {}",
            office.display()
        ));
    }
    drop(staging);
    Ok(())
}

/// [`fs::rename`] with the bounded retry of the desktop app's `renameSoon`.
fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    rename_retrying(
        &|from: &Path, to: &Path| fs::rename(from, to),
        from,
        to,
        &mut |attempt| thread::sleep(backoff(attempt)),
    )
}

/// Renames `from` onto `to`, calling `pause` with the retry number and
/// trying again while the error is one a retry can clear.
fn rename_retrying(
    rename: Rename<'_>,
    from: &Path,
    to: &Path,
    pause: &mut dyn FnMut(usize),
) -> io::Result<()> {
    let mut attempt = 0;
    loop {
        match rename(from, to) {
            Err(error) if attempt < RENAME_RETRIES && is_transient_rename_error(&error) => {
                pause(attempt);
                attempt += 1;
            }
            result => return result,
        }
    }
}

/// The pause before retry number `attempt`, doubling each time.
fn backoff(attempt: usize) -> Duration {
    RENAME_BACKOFF * (1 << attempt)
}

/// Whether a failed rename is the kind a scanner, an indexer, or a process
/// still holding the directory answers with while it finishes, and that
/// clears on its own: Windows reports a pending delete as access denied and
/// an open handle as busy.
fn is_transient_rename_error(error: &io::Error) -> bool {
    let busy = matches!(
        error.kind(),
        ErrorKind::PermissionDenied | ErrorKind::ResourceBusy
    );
    // A sharing or lock violation reaches `io::Error` without a kind, so
    // its raw code is the only signal.
    #[cfg(windows)]
    let busy = busy
        || error
            .raw_os_error()
            .is_some_and(|code| matches!(code, 32 | 33)); // ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION
    busy
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Env {
        pairs
            .iter()
            .map(|(key, value)| (OsString::from(key), OsString::from(value)))
            .collect()
    }

    #[test]
    fn the_interpreter_path_follows_the_platform_layout() {
        assert_eq!(python_rel_path(false), "bin/python");
        assert_eq!(python_rel_path(true), "Scripts/python.exe");
    }

    #[test]
    fn the_uv_version_line_is_parsed() {
        assert_eq!(
            parse_uv_version("uv 0.13.13 (x86_64-unknown-linux-gnu)\n"),
            Some(Version(0, 13, 13))
        );
        assert_eq!(
            parse_uv_version("uv 0.8.0 (aarch64-apple-darwin)"),
            Some(MINIMUM_UV)
        );
        for other in ["uv 1", "uv", "uvx 0.8.0", "", "uv 0.8.0.1", "uv x.1.2"] {
            assert_eq!(parse_uv_version(other), None, "{other:?} is no version");
        }
    }

    #[test]
    fn the_embedded_manifest_is_valid_and_every_package_smoke_imports() {
        let manifest = parse_manifest(MANIFEST).expect("the embedded manifest is valid");
        let statement = import_statement(&manifest.packages).expect("every package maps");
        assert!(statement.starts_with("import "), "{statement}");
        assert!(
            statement.contains("docx"),
            "python-docx imports as docx: {statement}"
        );
        assert!(
            statement.contains("PIL"),
            "pillow imports as PIL: {statement}"
        );
        assert_eq!(manifest_digest(MANIFEST).len(), 64);
    }

    #[test]
    fn a_package_without_an_import_name_fails_instead_of_weakening_the_smoke_test() {
        let packages = [Package {
            name: "unmapped-package".to_owned(),
            version: "1.0".to_owned(),
        }];
        let error = import_statement(&packages).unwrap_err().to_string();
        assert!(error.contains("unmapped-package"), "{error}");
    }

    #[test]
    fn a_manifest_that_could_smuggle_an_argument_is_refused() {
        let manifest = |packages: &str| {
            format!(
                "{{\"schemaVersion\":1,\"python\":{{\"version\":\"3.12\",\"installMirror\":\"https://m\"}},\
                 \"pypi\":{{\"index\":\"https://p\",\"mirror\":\"https://pm\"}},\"packages\":{packages}}}"
            )
        };
        assert!(
            parse_manifest(manifest(r#"[{"name":"pillow","version":"13.0.0"}]"#).as_bytes())
                .is_ok()
        );
        for packages in [
            r#"[]"#,
            r#"[{"name":"--index-url","version":"1"}]"#,
            r#"[{"name":"ok","version":"--find-links"}]"#,
            r#"[{"name":"ok","version":"1"},{"name":"ok","version":"2"}]"#,
            r#"[{"name":"a b","version":"1"}]"#,
        ] {
            assert!(
                parse_manifest(manifest(packages).as_bytes()).is_err(),
                "{packages} must be refused"
            );
        }
    }

    #[test]
    fn the_uv_environment_forces_the_managed_python_and_keeps_the_users_settings() {
        let runtime = Path::new("/home/ada/.neha/runtime");
        let manifest = parse_manifest(MANIFEST).unwrap();
        let base = env(&[
            ("PATH", "/usr/bin"),
            ("UV_CACHE_DIR", "/tmp/uv-cache"),
            ("UV_DEFAULT_INDEX", "https://pypi.example/simple"),
            ("UV_PYTHON_PREFERENCE", "system"),
            ("UV_MANAGED_PYTHON", "1"),
            ("UV_NO_MANAGED_PYTHON", "1"),
        ]);

        let official = uv_env(&base, runtime, &manifest, false);
        let value = |key: &str| env_value(&official, key).and_then(|v| v.to_str());
        assert_eq!(value("UV_PYTHON_PREFERENCE"), Some("only-managed"));
        assert_eq!(
            value("UV_PYTHON_INSTALL_DIR"),
            Some("/home/ada/.neha/runtime/python")
        );
        assert_eq!(
            value("UV_CACHE_DIR"),
            Some("/tmp/uv-cache"),
            "the user's cache wins"
        );
        assert_eq!(
            value("UV_DEFAULT_INDEX"),
            Some("https://pypi.example/simple")
        );
        assert_eq!(
            value("UV_PYTHON_INSTALL_MIRROR"),
            None,
            "official mode adds no mirror"
        );
        assert_eq!(
            value("UV_MANAGED_PYTHON"),
            None,
            "conflicting switches are dropped"
        );
        assert_eq!(value("UV_NO_MANAGED_PYTHON"), None);
        assert_eq!(value("MPLBACKEND"), Some("Agg"));
        assert_eq!(value("PATH"), Some("/usr/bin"), "PATH is inherited");

        let mirror = uv_env(&base, runtime, &manifest, true);
        let value = |key: &str| env_value(&mirror, key).and_then(|v| v.to_str());
        assert_eq!(
            value("UV_DEFAULT_INDEX"),
            Some("https://pypi.example/simple"),
            "the user's index still wins"
        );
        assert_eq!(
            value("UV_PYTHON_INSTALL_MIRROR"),
            Some(manifest.python.install_mirror.as_str()),
            "an unset mirror comes from the manifest"
        );

        let fresh = uv_env(&env(&[]), runtime, &manifest, true);
        let value = |key: &str| env_value(&fresh, key).and_then(|v| v.to_str());
        assert_eq!(
            value("UV_CACHE_DIR"),
            Some("/home/ada/.neha/runtime/cache/uv")
        );
        assert_eq!(
            value("UV_DEFAULT_INDEX"),
            Some(manifest.pypi.mirror.as_str())
        );
    }

    #[test]
    fn the_download_source_order_prefers_mirrors_for_china_and_never_retries_in_vain() {
        let official = package_sources(&env(&[("LANG", "en_US.UTF-8")]));
        assert_eq!(
            official,
            vec![false, true],
            "the official source goes first"
        );
        assert_eq!(
            package_sources(&env(&[("LANG", "zh_CN.UTF-8")])),
            vec![true, false]
        );
        assert_eq!(
            package_sources(&env(&[("LANGUAGE", "fr:zh_CN")])),
            vec![true, false]
        );
        assert_eq!(
            package_sources(&env(&[("TZ", "Asia/Shanghai")])),
            vec![true, false]
        );
        assert_eq!(
            package_sources(&env(&[("NEHA_UV_MIRROR", "https://m/")])),
            vec![true, false]
        );
        assert_eq!(
            package_sources(&env(&[("LC_ALL", "zhtw")])),
            vec![false, true],
            "only zh tags prefer mirrors"
        );
        assert_eq!(
            package_sources(&env(&[("NEHA_UV_MIRROR", "  ")])),
            vec![false, true]
        );

        let both_set = env(&[
            ("UV_PYTHON_INSTALL_MIRROR", "https://m/python"),
            ("UV_DEFAULT_INDEX", "https://m/simple"),
        ]);
        assert_eq!(
            package_sources(&both_set),
            vec![false],
            "the manifest mirrors would change nothing"
        );
    }

    #[test]
    fn a_failure_quotes_the_stderr_tail_without_credentials_or_control_characters() {
        let stderr = b"note\nDownloading x\nerror: failed for https://ada:s3cret@pypi.example/simple/a?token=t#f\n  Caused by: \x1b[31mred\x1b[0m https://pypi.example/ok\n";
        let detail = failure_detail(stderr);
        assert_eq!(
            detail,
            ": Downloading x | error: failed for https://***@pypi.example/simple/a?token=t#f | Caused by:  [31mred [0m https://pypi.example/ok"
        );
        assert_eq!(failure_detail(b""), "");
        let long = "x".repeat(MAX_DETAIL_CHARS + 10);
        assert_eq!(redact(&long).chars().count(), MAX_DETAIL_CHARS);
    }

    #[test]
    fn the_json_report_keeps_its_fields() {
        let prepared = Prepared {
            changed: false,
            python: PathBuf::from("/home/ada/.neha/runtime/office/bin/python"),
            manifest_digest: "d".repeat(64),
            packages: parse_manifest(MANIFEST).unwrap().packages,
            verified_at: "2026-12-23T03:00:00Z".to_owned(),
        };
        let report_json = report_json(&prepared).unwrap();
        let value: serde_json::Value = serde_json::from_str(&report_json).unwrap();
        assert_eq!(
            value
                .as_object()
                .map(|o| o.keys().cloned().collect::<Vec<_>>()),
            Some(
                [
                    "changed",
                    "manifestDigest",
                    "ok",
                    "packages",
                    "python",
                    "verifiedAt"
                ]
                .map(str::to_owned)
                .to_vec()
            )
        );
        let report: Report = serde_json::from_str(&report_json).unwrap();
        assert!(report.ok);
        assert!(!report.changed);
        assert_eq!(report.python, "/home/ada/.neha/runtime/office/bin/python");
        assert_eq!(report.manifest_digest, "d".repeat(64));
        assert_eq!(report.verified_at, "2026-12-23T03:00:00Z");
        assert_eq!(report.packages, parse_manifest(MANIFEST).unwrap().packages);
    }

    #[test]
    fn the_embedded_sitecustomize_is_the_shared_chart_defaults() {
        for expected in [
            "MPLBACKEND",
            "\"Agg\"",
            "WenQuanYi Zen Hei",
            "Microsoft YaHei",
            "PingFang SC",
            "Noto Sans CJK SC",
            "axes.unicode_minus",
            "_MatplotlibFinder",
            "sys.modules",
        ] {
            assert!(
                SITECUSTOMIZE.contains(expected),
                "sitecustomize.py names {expected}"
            );
        }
        assert!(
            !SITECUSTOMIZE.lines().any(|line| {
                line.trim_start().starts_with("import matplotlib")
                    || line.trim_start().starts_with("from matplotlib")
            }),
            "matplotlib is configured only once a script imports it"
        );
        assert_eq!(
            site_packages_relative("3.12", false),
            Path::new("lib/python3.12/site-packages")
        );
        assert_eq!(
            site_packages_relative("3.12", true),
            Path::new("Lib/site-packages")
        );
    }

    #[test]
    fn environment_names_match_case_insensitively_only_on_windows() {
        let mixed = env(&[
            ("Path", "C:\\Windows"),
            ("uv_python_preference", "system"),
            ("LANG", "C"),
        ]);
        assert_eq!(env_index(&mixed, "PATH", true), Some(0));
        assert_eq!(env_index(&mixed, "UV_PYTHON_PREFERENCE", true), Some(1));
        assert_eq!(
            env_index(&mixed, "PATH", false),
            None,
            "POSIX names are case-sensitive"
        );
        assert_eq!(env_index(&mixed, "LANG", false), Some(2));
        assert!(env_name_matches(OsStr::new("path"), "PATH", true));
        assert!(!env_name_matches(OsStr::new("PATHS"), "PATH", true));
        assert!(!env_name_matches(OsStr::new("path"), "PATH", false));
    }

    #[test]
    fn a_rename_is_retried_with_a_bounded_backoff_for_transient_errors_only() {
        let directory = tempfile::tempdir().unwrap();
        let from = directory.path().join("from");
        fs::create_dir(&from).unwrap();

        // Two transient failures, then the rename goes through.
        let attempts = Cell::new(0);
        let flaky = |from: &Path, to: &Path| {
            attempts.set(attempts.get() + 1);
            match attempts.get() {
                1 => Err(io::Error::from(ErrorKind::PermissionDenied)),
                2 => Err(io::Error::from(ErrorKind::ResourceBusy)),
                _ => fs::rename(from, to),
            }
        };
        let mut pauses = Vec::new();
        rename_retrying(
            &flaky,
            &from,
            &directory.path().join("to"),
            &mut |attempt| pauses.push(attempt),
        )
        .unwrap();
        assert_eq!(pauses, [0, 1], "one pause before each retry");
        assert!(directory.path().join("to").is_dir());
        let backoffs: Vec<u128> = (0..RENAME_RETRIES)
            .map(backoff)
            .map(|pause| pause.as_millis())
            .collect();
        assert_eq!(
            backoffs,
            [40, 80, 160, 320, 640],
            "the desktop app's schedule"
        );

        // Any other error is returned at once.
        let attempts = Cell::new(0);
        let fatal = |_from: &Path, _to: &Path| {
            attempts.set(attempts.get() + 1);
            Err::<(), _>(io::Error::other("disk failure"))
        };
        let mut pauses = 0;
        assert!(
            rename_retrying(
                &fatal,
                &from,
                &directory.path().join("elsewhere"),
                &mut |_| pauses += 1
            )
            .is_err()
        );
        assert_eq!((attempts.get(), pauses), (1, 0));

        // A transient error that never clears gives up after the retries.
        let attempts = Cell::new(0);
        let stuck = |_from: &Path, _to: &Path| {
            attempts.set(attempts.get() + 1);
            Err::<(), _>(io::Error::from(ErrorKind::PermissionDenied))
        };
        let mut pauses = Vec::new();
        assert!(
            rename_retrying(
                &stuck,
                &from,
                &directory.path().join("stuck"),
                &mut |attempt| pauses.push(attempt)
            )
            .is_err()
        );
        assert_eq!(pauses, [0, 1, 2, 3, 4]);
        assert_eq!(attempts.get(), RENAME_RETRIES + 1);
    }

    #[cfg(windows)]
    #[test]
    fn a_sharing_violation_is_a_transient_rename_error() {
        assert!(is_transient_rename_error(&io::Error::from_raw_os_error(32)));
        assert!(is_transient_rename_error(&io::Error::from_raw_os_error(5)));
        assert!(!is_transient_rename_error(&io::Error::from_raw_os_error(2)));
    }

    /// A live `office` directory holding a `receipt` and a staging directory
    /// with a staged environment beside it, as `prepare` has them when it
    /// publishes.
    fn publication(root: &Path, live: Option<&str>) -> (PathBuf, PathBuf, tempfile::TempDir) {
        let office = root.join("office");
        if let Some(content) = live {
            fs::create_dir_all(&office).unwrap();
            fs::write(office.join("receipt"), content).unwrap();
        }
        let staging = staging_dir(root).unwrap();
        let staged = staging.path().join("office");
        fs::create_dir_all(&staged).unwrap();
        fs::write(staged.join("receipt"), "staged").unwrap();
        (office, staged, staging)
    }

    #[test]
    fn a_failed_rollback_keeps_the_previous_environment_on_disk() {
        let root = tempfile::tempdir().unwrap();
        let (office, staged, staging) = publication(root.path(), Some("previous"));
        let kept = staging.path().to_owned();
        // Both the publish and the restore fail; neither error is transient.
        let fails_towards_office = |from: &Path, to: &Path| {
            if to == office.as_path() {
                Err(io::Error::other("simulated disk failure"))
            } else {
                fs::rename(from, to)
            }
        };

        let error = publish_with(&office, &staged, staging, &fails_towards_office)
            .unwrap_err()
            .to_string();

        let backup = kept.join("previous-office");
        assert!(error.contains(&backup.display().to_string()), "{error}");
        assert_eq!(
            fs::read_to_string(backup.join("receipt")).unwrap(),
            "previous",
            "the backup outlives the drop of the staging directory"
        );
        assert!(!office.exists(), "the failed environment never became live");
        assert!(
            kept.join("office").is_dir(),
            "the staged environment stays beside the backup"
        );
    }

    #[test]
    fn a_failed_publish_that_rolls_back_restores_the_previous_environment() {
        let root = tempfile::tempdir().unwrap();
        let (office, staged, staging) = publication(root.path(), Some("previous"));
        let kept = staging.path().to_owned();
        let failures = Cell::new(1);
        let fails_once = |from: &Path, to: &Path| {
            if to == office.as_path() && failures.get() == 1 {
                failures.set(0);
                Err(io::Error::other("simulated disk failure"))
            } else {
                fs::rename(from, to)
            }
        };

        let error = publish_with(&office, &staged, staging, &fails_once)
            .unwrap_err()
            .to_string();

        assert!(
            error.contains("cannot publish the new office environment"),
            "{error}"
        );
        assert_eq!(
            fs::read_to_string(office.join("receipt")).unwrap(),
            "previous",
            "the previous environment is live again"
        );
        assert!(
            !kept.exists(),
            "staging is cleaned once the rollback succeeded"
        );
    }

    #[test]
    fn a_successful_publish_replaces_the_live_environment_and_cleans_up() {
        let root = tempfile::tempdir().unwrap();
        // Without a live environment the staged one is simply published ...
        let (office, staged, staging) = publication(root.path(), None);
        let kept = staging.path().to_owned();
        publish(&office, &staged, staging).unwrap();
        assert_eq!(
            fs::read_to_string(office.join("receipt")).unwrap(),
            "staged"
        );
        assert!(!kept.exists());

        // ... and one that is replaced goes away with the staging directory.
        let (office, staged, staging) = publication(root.path(), Some("previous"));
        let kept = staging.path().to_owned();
        publish(&office, &staged, staging).unwrap();
        assert_eq!(
            fs::read_to_string(office.join("receipt")).unwrap(),
            "staged"
        );
        assert!(!kept.exists());
    }

    /// A stand-in for `uv` and, once "installed", for the Python interpreter.
    /// It records every invocation and the environment that matters here.
    #[cfg(unix)]
    const FAKE_UV: &str = r#"#!/bin/sh
LOG="${FAKE_UV_LOG:?}"
if [ "$1" = "-c" ]; then
  echo "python $1 $2" >> "$LOG"
  echo "  env UV_DEFAULT_INDEX=${UV_DEFAULT_INDEX:-<unset>} MPLBACKEND=${MPLBACKEND:-<unset>}" >> "$LOG"
  # Like Python, the smoke import finds sitecustomize in the venv's site-packages at startup.
  office="$(dirname "$0")/.."
  version="$(sed -n 's/^version_info = //p' "$office/pyvenv.cfg")"
  site="$office/lib/python$version/site-packages/sitecustomize.py"
  if [ -f "$site" ] && grep -q "WenQuanYi Zen Hei" "$site" && grep -q 'MPLBACKEND' "$site"; then
    echo "  sitecustomize=present" >> "$LOG"
  else
    echo "  sitecustomize=missing" >> "$LOG"
    echo "ModuleNotFoundError: No module named 'sitecustomize'" >&2
    exit 1
  fi
  if [ "${FAKE_UV_SMOKE_FAIL:-0}" = "1" ]; then
    echo "ModuleNotFoundError: No module named 'docx'" >&2
    exit 1
  fi
  exit 0
fi
echo "uv $*" >> "$LOG"
echo "  env UV_PYTHON_PREFERENCE=${UV_PYTHON_PREFERENCE:-<unset>} UV_PYTHON_INSTALL_DIR=${UV_PYTHON_INSTALL_DIR:-<unset>} UV_CACHE_DIR=${UV_CACHE_DIR:-<unset>} UV_DEFAULT_INDEX=${UV_DEFAULT_INDEX:-<unset>} UV_PYTHON_INSTALL_MIRROR=${UV_PYTHON_INSTALL_MIRROR:-<unset>} UV_MANAGED_PYTHON=${UV_MANAGED_PYTHON:-<unset>} UV_NO_MANAGED_PYTHON=${UV_NO_MANAGED_PYTHON:-<unset>}" >> "$LOG"
case "$1" in
  --version)
    echo "uv ${FAKE_UV_VERSION:-0.13.13} (fake-x86_64-unknown-linux-gnu)"
    exit 0
    ;;
  python)
    if [ "${FAKE_UV_FAIL:-}" = "python-install" ]; then
      echo "error: Failed to download cpython-3.12" >&2
      echo "  Caused by: https://ada:s3cret@mirror.example/python.tar.gz" >&2
      exit 1
    fi
    dir="${UV_PYTHON_INSTALL_DIR:?}/cpython-fake/bin"
    mkdir -p "$dir" && cp "${FAKE_PYTHON_SOURCE:?}" "$dir/python3" && chmod 755 "$dir/python3"
    exit $?
    ;;
  venv)
    if [ "${FAKE_UV_FAIL:-}" = "venv" ]; then
      echo "error: venv failed" >&2
      exit 1
    fi
    # venv --python <version> --relocatable <office>
    office="$5"
    mkdir -p "$office/bin" "$office/lib/python$3/site-packages" \
      && ln -sf "${UV_PYTHON_INSTALL_DIR:?}/cpython-fake/bin/python3" "$office/bin/python" \
      && printf 'home = %s/cpython-fake/bin\nversion_info = %s\n' "${UV_PYTHON_INSTALL_DIR:?}" "$3" > "$office/pyvenv.cfg"
    exit $?
    ;;
  pip)
    if [ "${FAKE_UV_FAIL:-}" = "pip" ] || { [ "${FAKE_UV_FAIL_PIP_OFFICIAL:-0}" = "1" ] && [ -z "${UV_DEFAULT_INDEX:-}" ]; }; then
      echo "error: pip failed" >&2
      exit 1
    fi
    exit 0
    ;;
esac
echo "fake uv: unexpected arguments: $*" >&2
exit 2
"#;

    #[cfg(unix)]
    mod fake_uv {
        use std::os::unix::fs::PermissionsExt as _;

        use super::*;

        /// A temporary home whose injected environment resolves `uv` to the
        /// fake, with an invocation log beside it.
        struct Fixture {
            _directory: tempfile::TempDir,
            home: PathBuf,
            log: PathBuf,
            env: Env,
        }

        impl Fixture {
            fn with_uv() -> Self {
                let directory = tempfile::tempdir().unwrap();
                let home = directory.path().join("home");
                fs::create_dir_all(&home).unwrap();
                let bin = directory.path().join("bin");
                fs::create_dir_all(&bin).unwrap();
                let source = directory.path().join("fake-source");
                fs::write(&source, FAKE_UV).unwrap();
                fs::set_permissions(&source, fs::Permissions::from_mode(0o755)).unwrap();
                fs::write(bin.join(UV), FAKE_UV).unwrap();
                fs::set_permissions(bin.join(UV), fs::Permissions::from_mode(0o755)).unwrap();
                let log = directory.path().join("invocations.log");
                fs::write(&log, "").unwrap();
                let mut fixture = Self::with_path(directory, home, log, bin);
                fixture.set("FAKE_PYTHON_SOURCE", &source.to_string_lossy());
                fixture
            }

            /// The same home with no `uv` anywhere on `PATH`.
            fn without_uv() -> Self {
                let directory = tempfile::tempdir().unwrap();
                let home = directory.path().join("home");
                fs::create_dir_all(&home).unwrap();
                let log = directory.path().join("invocations.log");
                fs::write(&log, "").unwrap();
                let empty = directory.path().join("empty-bin");
                fs::create_dir_all(&empty).unwrap();
                Self::with_path(directory, home, log, empty)
            }

            fn with_path(
                directory: tempfile::TempDir,
                home: PathBuf,
                log: PathBuf,
                bin: PathBuf,
            ) -> Self {
                let mut env = env(&[("HOME", &home.to_string_lossy())]);
                env_set(
                    &mut env,
                    "PATH",
                    format!("{}:/usr/local/bin:/usr/bin:/bin", bin.display()),
                );
                env_set(&mut env, "FAKE_UV_LOG", log.as_os_str());
                Self {
                    _directory: directory,
                    home,
                    log,
                    env,
                }
            }

            fn set(&mut self, key: &str, value: &str) {
                env_set(&mut self.env, key, value);
            }

            fn log(&self) -> String {
                fs::read_to_string(&self.log).unwrap()
            }

            fn office(&self) -> PathBuf {
                self.home.join(OFFICE_RUNTIME_DIR)
            }

            fn runtime_entries(&self) -> Vec<String> {
                let mut names: Vec<String> = fs::read_dir(self.home.join(RUNTIME_DIR))
                    .unwrap()
                    .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                    .collect();
                names.sort();
                names
            }

            fn prepare(&self, force: bool) -> Result<Prepared> {
                prepare(&Prepare {
                    home: &self.home,
                    env: &self.env,
                    force,
                    log: &|_: &str| {},
                })
            }

            fn receipt(&self) -> Receipt {
                serde_json::from_str(&fs::read_to_string(self.office().join(RECEIPT_FILE)).unwrap())
                    .unwrap()
            }
        }

        #[test]
        fn installs_the_runtime_with_the_uv_on_path() {
            let fixture = Fixture::with_uv();
            let manifest = parse_manifest(MANIFEST).unwrap();

            let prepared = fixture.prepare(false).expect("the install succeeds");

            assert!(prepared.changed);
            assert_eq!(prepared.manifest_digest, manifest_digest(MANIFEST));
            assert_eq!(
                prepared.python,
                std::path::absolute(fixture.office().join("bin/python")).unwrap()
            );
            // The same fail-closed probe the daemon uses verifies the result.
            assert_eq!(office_python(&fixture.home), Some(prepared.python.clone()));

            // The receipt is the one the desktop writes and its fast path reads.
            let receipt = fixture.receipt();
            assert_eq!(receipt.schema_version, 1);
            assert_eq!(receipt.manifest_digest, manifest_digest(MANIFEST));
            assert_eq!(receipt.python_rel_path, "bin/python");
            assert_eq!(receipt.packages, manifest.packages);
            assert!(!receipt.verified_at.is_empty());
            let mode = fs::metadata(fixture.office().join(RECEIPT_FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "the receipt is private to the machine user");

            // The managed Python lives under runtime/python and the venv links to it.
            let managed = fixture
                .home
                .join(RUNTIME_DIR)
                .join(MANAGED_PYTHON_DIR)
                .join("cpython-fake/bin/python3");
            assert!(managed.is_file());
            assert_eq!(fixture.runtime_entries(), ["cache", "office", "python"]);

            // The uv steps ran in order inside the isolated environment.
            let log = fixture.log();
            let position = |needle: &str| {
                log.find(needle)
                    .unwrap_or_else(|| panic!("{needle:?} missing from:\n{log}"))
            };
            let version = manifest.python.version.as_str();
            let python_install = position(&format!(
                "uv python install --no-bin --no-registry {version}"
            ));
            let venv = position(&format!("uv venv --python {version} --relocatable "));
            let pip = position("uv pip install --python ");
            let smoke = position("python -c import ");
            assert!(position("uv --version\n") < python_install);
            assert!(python_install < venv && venv < pip && pip < smoke);
            assert!(
                log[..python_install].contains("UV_PYTHON_PREFERENCE=<unset>"),
                "the version probe runs in the user's own environment"
            );
            let install = &log[python_install..venv];
            assert!(install.contains("UV_PYTHON_PREFERENCE=only-managed"));
            let runtime = fixture.home.join(RUNTIME_DIR);
            assert!(install.contains(&format!(
                "UV_PYTHON_INSTALL_DIR={}/python",
                runtime.display()
            )));
            assert!(install.contains(&format!("UV_CACHE_DIR={}/cache/uv", runtime.display())));
            assert!(install.contains("UV_DEFAULT_INDEX=<unset>"));
            assert!(install.contains("UV_MANAGED_PYTHON=<unset>"));
            assert!(install.contains("UV_NO_MANAGED_PYTHON=<unset>"));
            assert!(
                log[venv..pip].contains(".office-staging-"),
                "the venv is built in staging"
            );
            assert!(
                log[pip..smoke].contains("/office/bin/python --only-binary :all: python-docx==")
            );
            assert!(log[pip..smoke].contains(&format!(
                " matplotlib=={}",
                last_version(&manifest, "matplotlib")
            )));
            assert!(log[smoke..].contains(" docx") && log[smoke..].contains(" PIL"));
            assert!(log[smoke..].contains("MPLBACKEND=Agg"));
            assert!(
                log[smoke..].contains("sitecustomize=present"),
                "the smoke import ran with the shared chart defaults in place: {}",
                &log[smoke..]
            );

            // The published environment carries the desktop app's chart defaults,
            // private to the machine user.
            let sitecustomize = fixture
                .office()
                .join("lib/python3.12/site-packages")
                .join(SITECUSTOMIZE_FILE);
            assert_eq!(fs::read_to_string(&sitecustomize).unwrap(), SITECUSTOMIZE);
            let mode = fs::metadata(&sitecustomize).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                mode, 0o600,
                "sitecustomize.py is private to the machine user"
            );
        }

        fn last_version(manifest: &Manifest, name: &str) -> String {
            manifest
                .packages
                .iter()
                .find(|package| package.name == name)
                .map(|package| package.version.clone())
                .unwrap()
        }

        #[test]
        fn reuses_a_verified_environment_until_the_manifest_or_force_changes() {
            let fixture = Fixture::with_uv();
            let first = fixture.prepare(false).unwrap();
            assert!(first.changed);
            let installed = fixture.log();

            let second = fixture.prepare(false).unwrap();
            assert!(!second.changed);
            assert_eq!(second.python, first.python);
            assert_eq!(
                second.verified_at, first.verified_at,
                "the receipt is read back"
            );
            assert_eq!(fixture.log(), installed, "the fast path starts no uv");

            // A receipt for another manifest is not this build's environment.
            let receipt_path = fixture.office().join(RECEIPT_FILE);
            let mut receipt = fixture.receipt();
            receipt.manifest_digest = "0".repeat(64);
            fs::write(&receipt_path, serde_json::to_string(&receipt).unwrap()).unwrap();
            let third = fixture.prepare(false).unwrap();
            assert!(third.changed, "a stale manifest reinstalls");
            assert_eq!(fixture.receipt().manifest_digest, manifest_digest(MANIFEST));
            assert_eq!(fixture.log().matches("uv --version").count(), 2);

            // --force rebuilds even a matching environment.
            let forced = fixture.prepare(true).unwrap();
            assert!(forced.changed);
            assert_eq!(fixture.log().matches("uv --version").count(), 3);
            assert_eq!(fixture.runtime_entries(), ["cache", "office", "python"]);
        }

        #[test]
        fn an_older_runtime_without_the_shared_sitecustomize_is_rebuilt() {
            let fixture = Fixture::with_uv();
            assert!(fixture.prepare(false).unwrap().changed);
            let sitecustomize = fixture
                .office()
                .join("lib/python3.12/site-packages")
                .join(SITECUSTOMIZE_FILE);
            fs::remove_file(&sitecustomize).unwrap();

            let repaired = fixture.prepare(false).unwrap();
            assert!(
                repaired.changed,
                "a valid receipt alone must not hide a missing shared chart hook"
            );
            assert_eq!(fs::read_to_string(&sitecustomize).unwrap(), SITECUSTOMIZE);

            fs::write(&sitecustomize, "old defaults\n").unwrap();
            let replaced = fixture.prepare(false).unwrap();
            assert!(replaced.changed, "mismatched chart defaults are rebuilt");
            assert_eq!(fs::read_to_string(&sitecustomize).unwrap(), SITECUSTOMIZE);
        }

        #[test]
        fn names_the_missing_uv_and_how_to_install_it() {
            let fixture = Fixture::without_uv();
            let error = fixture.prepare(false).unwrap_err().to_string();
            assert!(error.contains("`uv` was not found on PATH"), "{error}");
            assert!(
                error.contains("https://docs.astral.sh/uv/getting-started/installation/"),
                "{error}"
            );
            assert!(
                !fixture.home.join(RUNTIME_DIR).exists(),
                "nothing is created without uv"
            );
        }

        #[test]
        fn refuses_a_linked_managed_directory_before_creating_anything() {
            let outside = tempfile::tempdir().unwrap();
            for relative in [
                ".neha",
                ".neha/runtime",
                ".neha/runtime/python",
                ".neha/runtime/cache",
                ".neha/runtime/cache/uv",
                ".neha/runtime/office",
            ] {
                let fixture = Fixture::with_uv();
                let target = outside.path().join(relative.replace('/', "-"));
                fs::create_dir_all(&target).unwrap();
                let link = fixture.home.join(relative);
                fs::create_dir_all(link.parent().unwrap()).unwrap();
                std::os::unix::fs::symlink(&target, &link).unwrap();

                let error = fixture.prepare(false).unwrap_err().to_string();

                assert!(
                    error.contains(&format!(
                        "{} must be a real directory, not a link",
                        link.display()
                    )),
                    "{relative}: {error}"
                );
                assert_eq!(
                    fs::read_dir(&target).unwrap().count(),
                    0,
                    "{relative}: the link target stays untouched"
                );
                assert!(
                    fixture.log().is_empty(),
                    "{relative}: uv is not even probed"
                );
            }

            // A file where a managed directory belongs is refused the same way.
            let fixture = Fixture::with_uv();
            let runtime = fixture.home.join(RUNTIME_DIR);
            fs::create_dir_all(&runtime).unwrap();
            fs::write(runtime.join("python"), "not a directory").unwrap();
            let error = fixture.prepare(false).unwrap_err().to_string();
            assert!(
                error.contains("must be a real directory, not a link"),
                "{error}"
            );
            assert!(!runtime.join("cache").exists(), "nothing is created");
            assert!(fixture.log().is_empty());
        }

        #[test]
        fn refuses_a_uv_too_old_for_the_install_flags() {
            let mut fixture = Fixture::with_uv();
            fixture.set("FAKE_UV_VERSION", "0.7.22");
            let error = fixture.prepare(false).unwrap_err().to_string();
            assert!(
                error.contains("uv 0.7.22") && error.contains("0.8.0"),
                "{error}"
            );
            assert_eq!(
                fixture.log().lines().count(),
                2,
                "only the version probe ran"
            );
            assert!(!fixture.home.join(RUNTIME_DIR).exists());
        }

        #[test]
        fn a_failed_step_fails_closed_and_redacts_the_stderr_it_quotes() {
            let mut fixture = Fixture::with_uv();
            fixture.set("FAKE_UV_FAIL", "python-install");
            let error = fixture.prepare(false).unwrap_err().to_string();
            assert!(
                error.contains("`uv python install` exited with code 1"),
                "{error}"
            );
            assert!(error.contains("Failed to download cpython-3.12"), "{error}");
            assert!(
                error.contains("https://***@mirror.example/python.tar.gz"),
                "{error}"
            );
            assert!(
                !error.contains("s3cret"),
                "credentials never reach the message: {error}"
            );
            assert_eq!(
                fixture.log().matches("uv python install").count(),
                2,
                "both sources were tried"
            );
            assert_eq!(
                office_python(&fixture.home),
                None,
                "no receipt means no runtime"
            );
            assert_eq!(
                fixture.runtime_entries(),
                ["cache", "python"],
                "no office and no staging remain"
            );
        }

        #[test]
        fn a_failed_rebuild_keeps_the_installed_environment() {
            let mut fixture = Fixture::with_uv();
            fixture.prepare(false).unwrap();
            let installed = fixture.receipt();
            let live = office_python(&fixture.home).unwrap();

            fixture.set("FAKE_UV_SMOKE_FAIL", "1");
            let error = fixture.prepare(true).unwrap_err().to_string();
            assert!(
                error.contains("the office smoke import exited with code 1: ModuleNotFoundError"),
                "{error}"
            );
            assert_eq!(
                office_python(&fixture.home),
                Some(live),
                "the live environment stays"
            );
            assert_eq!(fixture.receipt(), installed, "its receipt is untouched");
            assert_eq!(fixture.runtime_entries(), ["cache", "office", "python"]);
        }

        #[test]
        fn retries_once_with_the_manifest_mirrors_when_the_official_source_fails() {
            let manifest = parse_manifest(MANIFEST).unwrap();
            let mut fixture = Fixture::with_uv();
            fixture.set("FAKE_UV_FAIL_PIP_OFFICIAL", "1");
            let prepared = fixture.prepare(false).expect("the mirror attempt succeeds");
            assert!(prepared.changed);

            let log = fixture.log();
            let official = log.find("uv pip install").unwrap();
            let mirror = official + 1 + log[official + 1..].find("uv pip install").unwrap();
            assert!(log[official..mirror].contains("UV_DEFAULT_INDEX=<unset>"));
            let after = &log[mirror..];
            assert!(after.contains(&format!("UV_DEFAULT_INDEX={}", manifest.pypi.mirror)));
            assert!(after.contains(&format!(
                "UV_PYTHON_INSTALL_MIRROR={}",
                manifest.python.install_mirror
            )));
            assert!(
                after.contains("python -c import "),
                "the verified env is the mirror one"
            );
        }

        #[test]
        fn a_chinese_locale_starts_with_the_manifest_mirrors() {
            let manifest = parse_manifest(MANIFEST).unwrap();
            let mut fixture = Fixture::with_uv();
            fixture.set("LANG", "zh_CN.UTF-8");
            fixture.prepare(false).unwrap();
            let log = fixture.log();
            assert!(log.contains(&format!("UV_DEFAULT_INDEX={}", manifest.pypi.mirror)));
            assert_eq!(
                log.matches("uv python install").count(),
                1,
                "no retry when it works"
            );
        }
    }
}
