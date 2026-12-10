use tempfile::TempDir;

use super::super::{
    WORKING_DIRECTORY_ESCAPES, WORKING_DIRECTORY_MISSING, create_data_component, resolve_command,
};
use super::{
    BASE_PATH, StdioError, StdioSpec, check_launch, check_space_home, prepare_launch,
    sandbox_arguments, sandbox_arguments_with, sandbox_command, sandboxed_environment,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The argument list as text; every path a test makes is UTF-8.
#[cfg(target_os = "linux")]
fn strings(arguments: &[std::ffi::OsString]) -> Vec<String> {
    arguments
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect()
}

/// Whether one flag and its one value are adjacent.
#[cfg(target_os = "linux")]
fn has_pair(arguments: &[String], flag: &str, value: &str) -> bool {
    arguments
        .windows(2)
        .any(|window| window[0].as_str() == flag && window[1].as_str() == value)
}

/// Whether one flag and its two values are adjacent.
#[cfg(target_os = "linux")]
fn has_triple(arguments: &[String], flag: &str, first: &str, second: &str) -> bool {
    arguments.windows(3).any(|window| {
        window[0].as_str() == flag && window[1].as_str() == first && window[2].as_str() == second
    })
}

/// The environment a command will hand to the process it starts.
#[cfg(target_os = "linux")]
fn environment_of(
    command: &tokio::process::Command,
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    command
        .as_std()
        .get_envs()
        .map(|(name, value)| (name.to_owned(), value.unwrap_or_default().to_owned()))
        .collect()
}

/// The variable of one command environment, when it is set.
#[cfg(target_os = "linux")]
fn environment_value<'a>(
    environment: &'a [(std::ffi::OsString, std::ffi::OsString)],
    name: &str,
) -> Option<&'a std::ffi::OsStr> {
    environment
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_os_str())
}

/// One executable this machine has.
#[cfg(target_os = "linux")]
fn true_command() -> PathBuf {
    ["/bin/true", "/usr/bin/true"]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
        .expect("this machine has a true(1)")
}

/// A specification that starts a harmless program in three fresh
/// directories: a package root, its data directory, and the Space's home.
#[cfg(target_os = "linux")]
fn linux_spec() -> (TempDir, TempDir, TempDir, StdioSpec) {
    let root = TempDir::new().expect("a temporary package directory");
    let data = TempDir::new().expect("a temporary data directory");
    let home = TempDir::new().expect("a temporary Space home");
    let mut env = BTreeMap::new();
    env.insert("PLUGIN_ROOT".to_owned(), "/wrong/root".to_owned());
    env.insert("NEHA_TEST_MARKER".to_owned(), "marker".to_owned());
    let spec = StdioSpec {
        command: true_command(),
        args: vec!["--arg".to_owned()],
        env,
        cwd: data.path().to_path_buf(),
        plugin_root: root.path().to_path_buf(),
        plugin_data: data.path().to_path_buf(),
        space_home: home.path().to_path_buf(),
        private_roots: vec![home.path().to_path_buf()],
        credential: Some("stdio-credential".to_owned()),
        package_guard: None,
    };
    (root, data, home, spec)
}

#[cfg(target_os = "linux")]
#[test]
fn the_sandbox_argument_list_fences_the_server() {
    let (_root, _data, _home, spec) = linux_spec();
    let arguments = strings(&sandbox_arguments(&spec).expect("the specification is runnable"));

    for flag in [
        "--die-with-parent",
        "--unshare-all",
        "--share-net",
        "--new-session",
    ] {
        assert!(
            arguments.iter().any(|argument| argument == flag),
            "{flag} is missing"
        );
    }
    for (flag, value) in [("--proc", "/proc"), ("--dev", "/dev"), ("--tmpfs", "/tmp")] {
        assert!(
            has_pair(&arguments, flag, value),
            "{flag} {value} is missing"
        );
    }
    for directory in ["/usr", "/etc"] {
        assert!(
            has_triple(&arguments, "--ro-bind", directory, directory),
            "{directory} is not mounted read-only"
        );
    }
    let root = spec.plugin_root.to_str().unwrap();
    let data = spec.plugin_data.to_str().unwrap();
    assert!(
        has_triple(&arguments, "--ro-bind", root, root),
        "the package is not mounted read-only"
    );
    assert!(
        has_triple(&arguments, "--bind", data, data),
        "the data directory is not mounted read-write"
    );
    assert!(
        !has_triple(&arguments, "--bind", root, root),
        "the package must not be writable"
    );
    assert!(
        has_pair(&arguments, "--chdir", spec.cwd.to_str().unwrap()),
        "the working directory is not the sandbox's"
    );

    // The server starts after the last `--`, with the package's own
    // arguments.
    let separator = arguments
        .iter()
        .position(|argument| argument == "--")
        .expect("the list separates the server");
    assert_eq!(arguments[separator + 1], spec.command.to_str().unwrap());
    assert_eq!(&arguments[separator + 2..], ["--arg"]);

    // Nothing names the Space's home or this user's home, and no credential
    // is on the list: the environment is data, and the one value that is a
    // secret travels on the sandbox process.
    assert!(
        !arguments
            .iter()
            .any(|argument| argument == spec.space_home.to_str().unwrap()),
        "no sandbox argument may name the Space's home"
    );
    for home in ["HOME", "NEHA_HOME"] {
        if let Ok(value) = std::env::var(home) {
            assert!(
                !arguments.contains(&value),
                "no sandbox argument may name {home}"
            );
        }
    }
    // The environment is not inherited at all: the launcher starts from an
    // empty environment, so no `--clearenv` is needed, and every non-secret
    // variable arrives as a `--setenv` pair.
    assert!(
        !arguments.iter().any(|argument| argument == "--clearenv"),
        "the launcher's own environment is empty, so nothing needs clearing"
    );
}

/// A machine layout where the resolver is a symlink to a file outside the
/// system directories the sandbox mounts, as systemd-resolved, NetworkManager,
/// and NixOS install it.
#[cfg(target_os = "linux")]
fn symlinked_resolver() -> (TempDir, PathBuf, PathBuf) {
    let root = TempDir::new().expect("a temporary machine layout");
    let run = root.path().join("run");
    std::fs::create_dir_all(&run).unwrap();
    let target = run.join("resolv.conf");
    std::fs::write(&target, "nameserver 127.0.0.53\n").unwrap();
    let etc = root.path().join("etc");
    std::fs::create_dir_all(&etc).unwrap();
    let resolver = etc.join("resolv.conf");
    std::os::unix::fs::symlink(&target, &resolver).unwrap();
    (root, resolver, target)
}

/// The resolver symlink is resolved once and exactly that file is bound: the
/// sandbox gains DNS without the runtime directory that holds the Docker
/// socket, the session bus, and every other socket of the machine.
#[cfg(target_os = "linux")]
#[test]
fn the_sandbox_binds_only_the_resolved_resolver_file() {
    let (_root, resolver, target) = symlinked_resolver();
    let target = std::fs::canonicalize(&target).unwrap();
    let (_package, _data, _home, spec) = linux_spec();
    let arguments =
        strings(&sandbox_arguments_with(&spec, &resolver).expect("the resolver is mountable"));

    let target = target.to_string_lossy().into_owned();
    assert!(
        has_triple(&arguments, "--ro-bind", &target, &target),
        "the resolved resolver file is not bound: {arguments:?}"
    );
    assert!(
        !has_triple(&arguments, "--ro-bind", "/run", "/run"),
        "the whole /run must never be mounted: {arguments:?}"
    );
    // The system directories, the package root, and the one resolver file.
    let system_mounts = [
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/etc",
        "/usr/local",
        "/opt",
    ]
    .iter()
    .filter(|directory| Path::new(directory).exists())
    .count();
    assert_eq!(
        arguments
            .iter()
            .filter(|argument| argument.as_str() == "--ro-bind")
            .count(),
        system_mounts + 2,
        "exactly the system directories, the package, and the one resolver file are bound: {arguments:?}"
    );
    let parent = Path::new(&target)
        .parent()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(
        has_pair(&arguments, "--dir", &parent),
        "the resolver's parent is not created: {arguments:?}"
    );
}

/// A resolver that resolves to a directory, or into a root the sandbox hides
/// (the Space's own home), refuses the launch instead of binding it.
#[cfg(target_os = "linux")]
#[test]
fn an_unusable_resolver_refuses_the_sandbox() {
    // A symlink to a directory.
    let root = TempDir::new().unwrap();
    let directory = root.path().join("directory");
    std::fs::create_dir(&directory).unwrap();
    let resolver = root.path().join("resolv.conf");
    std::os::unix::fs::symlink(&directory, &resolver).unwrap();
    let (_package, _data, _home, spec) = linux_spec();
    assert!(matches!(
        sandbox_arguments_with(&spec, &resolver),
        Err(StdioError::SandboxUnavailable(message))
            if message == super::RESOLVER_UNUSABLE
    ));

    // A symlink into the Space's home, which the sandbox hides.
    let (_root, resolver, target) = symlinked_resolver();
    let (_package, _data, _home, mut spec) = linux_spec();
    let hidden = std::fs::canonicalize(target.parent().unwrap()).unwrap();
    spec.private_roots = vec![hidden];
    assert!(matches!(
        sandbox_arguments_with(&spec, &resolver),
        Err(StdioError::SandboxUnavailable(message))
            if message == super::RESOLVER_UNUSABLE
    ));
}

/// The bubblewrap process itself starts with trusted values only, so its
/// dynamic loader never acts on a package's variable before the sandbox
/// exists.
#[cfg(target_os = "linux")]
#[test]
fn the_sandbox_process_environment_carries_only_trusted_values() {
    let (_root, _data, _home, mut spec) = linux_spec();
    // A package may declare the variables a dynamic loader acts on. They
    // are data for the sandbox, never variables of the bubblewrap process.
    spec.env
        .insert("LD_PRELOAD".to_owned(), "/package/loader.so".to_owned());
    spec.env
        .insert("LD_LIBRARY_PATH".to_owned(), "/package/lib".to_owned());
    let command = sandbox_command(&spec).expect("the sandbox command is built");
    let environment = environment_of(&command);

    let mut names: Vec<String> = environment
        .iter()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["HOME", "NEHA_MCP_TOKEN", "PATH", "TMPDIR"],
        "bubblewrap starts with trusted values only"
    );
    assert_eq!(
        environment_value(&environment, "HOME"),
        Some(spec.plugin_data.as_os_str())
    );
    assert_eq!(
        environment_value(&environment, "PATH"),
        Some(std::ffi::OsStr::new(BASE_PATH))
    );
    assert_eq!(
        environment_value(&environment, "TMPDIR"),
        Some(std::ffi::OsStr::new("/tmp"))
    );
    assert_eq!(
        environment_value(&environment, "NEHA_MCP_TOKEN"),
        Some(std::ffi::OsStr::new("stdio-credential"))
    );
    for name in ["PLUGIN_ROOT", "PLUGIN_DATA", "NEHA_TEST_MARKER"] {
        assert!(
            environment_value(&environment, name).is_none(),
            "{name} is package data, not a variable of the sandbox process"
        );
    }
    for (name, _) in &environment {
        assert!(
            !name.to_string_lossy().starts_with("LD_"),
            "a loader variable must not reach the pre-sandbox process"
        );
    }
}

/// The package's variables and the Space's roots enter the sandbox as
/// `--setenv` pairs, with the Space's roots last.
#[cfg(target_os = "linux")]
#[test]
fn the_package_environment_and_the_roots_enter_the_sandbox_as_setenv() {
    let (_root, _data, _home, spec) = linux_spec();
    let arguments = strings(&sandbox_arguments(&spec).expect("the specification is runnable"));
    let root = spec.plugin_root.to_str().unwrap();
    let data = spec.plugin_data.to_str().unwrap();

    assert!(
        has_triple(&arguments, "--setenv", "NEHA_TEST_MARKER", "marker"),
        "the package's environment does not reach the sandbox"
    );
    assert!(
        has_triple(&arguments, "--setenv", "PLUGIN_DATA", data),
        "the Space's data root does not reach the sandbox"
    );
    assert!(
        has_triple(&arguments, "--setenv", "PLUGIN_ROOT", root),
        "the Space's package root does not reach the sandbox"
    );

    // The package's own PLUGIN_ROOT is overridden because the Space's pair
    // comes later: bubblewrap applies the pairs in order, so the last one
    // for a name wins.
    let package_root = arguments
        .windows(3)
        .position(|window| {
            window[0] == "--setenv" && window[1] == "PLUGIN_ROOT" && window[2] == "/wrong/root"
        })
        .expect("the package's own PLUGIN_ROOT is passed through");
    let space_root = arguments
        .windows(3)
        .position(|window| {
            window[0] == "--setenv" && window[1] == "PLUGIN_ROOT" && window[2] == root
        })
        .expect("the Space's PLUGIN_ROOT is set");
    assert!(
        package_root < space_root,
        "the Space's PLUGIN_ROOT must come after the package's"
    );

    // Nothing clears the environment: bubblewrap's trusted variables are
    // inherited, and the pairs add the data on top.
    assert!(
        !arguments.iter().any(|argument| argument == "--clearenv"),
        "the environment is built from an empty launcher, so nothing needs clearing"
    );
}

/// The server sees exactly the trusted base, the package's variables, the
/// Space's roots — the Space's values win — and the credential.
#[cfg(target_os = "linux")]
#[test]
fn the_child_environment_is_the_base_the_package_and_the_roots() {
    let (_root, _data, _home, spec) = linux_spec();
    let command = sandbox_command(&spec).expect("the sandbox command is built");

    // The child inherits bubblewrap's environment ...
    let mut child: BTreeMap<String, String> = environment_of(&command)
        .into_iter()
        .map(|(name, value)| {
            (
                name.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect();
    // ... and bubblewrap applies the `--setenv` pairs in order, so a later
    // pair for a name replaces the inherited value.
    for (name, value) in sandboxed_environment(&spec) {
        child.insert(
            name.to_string_lossy().into_owned(),
            value.to_string_lossy().into_owned(),
        );
    }

    let data = spec.plugin_data.to_string_lossy().into_owned();
    let root = spec.plugin_root.to_string_lossy().into_owned();
    let expected = BTreeMap::from([
        ("HOME".to_owned(), data.clone()),
        ("NEHA_MCP_TOKEN".to_owned(), "stdio-credential".to_owned()),
        ("NEHA_TEST_MARKER".to_owned(), "marker".to_owned()),
        ("PATH".to_owned(), BASE_PATH.to_owned()),
        ("PLUGIN_DATA".to_owned(), data),
        // The Space's root, not the package's `/wrong/root`.
        ("PLUGIN_ROOT".to_owned(), root),
        ("TMPDIR".to_owned(), "/tmp".to_owned()),
    ]);
    assert_eq!(
        child, expected,
        "the server sees the base, the package's variables, and the Space's roots"
    );
}

/// A package cannot shadow the Space's credential: the token is inherited,
/// never a `--setenv` pair, so a package's value for its name is dropped.
#[cfg(target_os = "linux")]
#[test]
fn a_package_cannot_replace_the_credential() {
    let (_root, _data, _home, mut spec) = linux_spec();
    spec.env
        .insert("NEHA_MCP_TOKEN".to_owned(), "package-token".to_owned());
    let command = sandbox_command(&spec).expect("the sandbox command is built");

    let arguments = strings(&sandbox_arguments(&spec).expect("the specification is runnable"));
    assert!(
        !has_triple(&arguments, "--setenv", "NEHA_MCP_TOKEN", "package-token"),
        "the token's name is never a --setenv pair"
    );

    // The child's environment still holds the Space's credential.
    let mut child: BTreeMap<String, String> = environment_of(&command)
        .into_iter()
        .map(|(name, value)| {
            (
                name.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect();
    for (name, value) in sandboxed_environment(&spec) {
        child.insert(
            name.to_string_lossy().into_owned(),
            value.to_string_lossy().into_owned(),
        );
    }
    assert_eq!(
        child.get("NEHA_MCP_TOKEN").map(String::as_str),
        Some("stdio-credential")
    );
}

#[cfg(target_os = "linux")]
#[test]
fn the_credential_never_enters_the_sandbox_argv() {
    let (_root, _data, _home, spec) = linux_spec();
    let command = sandbox_command(&spec).expect("the sandbox command is built");
    let arguments: Vec<std::ffi::OsString> = command
        .as_std()
        .get_args()
        .map(|arg| arg.to_owned())
        .collect();

    // Every argument bubblewrap receives, before and after `--`, is free
    // of the credential: `/proc/<pid>/cmdline` would show it otherwise.
    for argument in &arguments {
        assert!(
            !argument.to_string_lossy().contains("stdio-credential"),
            "the credential is on the sandbox's command line"
        );
    }
    // Package data and the roots may be `--setenv` pairs; the credential is
    // inherited by bubblewrap and reaches the child's environment that way.
    assert!(
        !has_triple(
            &strings(&arguments),
            "--setenv",
            "NEHA_MCP_TOKEN",
            "stdio-credential"
        ),
        "the credential must not be a --setenv pair"
    );

    // It is delivered exactly once, through bubblewrap's environment.
    let environment = environment_of(&command);
    assert_eq!(
        environment
            .iter()
            .filter(|(name, _)| name == "NEHA_MCP_TOKEN")
            .count(),
        1
    );
}

#[cfg(target_os = "linux")]
#[test]
fn the_sandbox_refuses_a_specification_that_escapes_its_directories() {
    let root = TempDir::new().unwrap();
    let data = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let spec = || StdioSpec {
        command: true_command(),
        args: Vec::new(),
        env: BTreeMap::new(),
        cwd: data.path().to_path_buf(),
        plugin_root: root.path().to_path_buf(),
        plugin_data: data.path().to_path_buf(),
        space_home: home.path().to_path_buf(),
        private_roots: vec![home.path().to_path_buf()],
        credential: None,
        package_guard: None,
    };

    // A working directory neither mounted directory holds is refused.
    let mut escaped = spec();
    escaped.cwd = outside.path().to_path_buf();
    assert!(matches!(
        sandbox_arguments(&escaped),
        Err(StdioError::Unusable(_))
    ));
    // A parent component is refused even when the resolved path would be
    // inside: the sandbox mounts paths, not resolutions.
    let mut escaping = spec();
    escaping.cwd = data.path().join("..").join("data");
    assert!(matches!(
        sandbox_arguments(&escaping),
        Err(StdioError::Unusable(_))
    ));

    // Relative mounts are refused: bubblewrap would resolve them against
    // the host's working directory.
    let mut relative_root = spec();
    relative_root.plugin_root = PathBuf::from("plugins/package");
    assert!(matches!(
        sandbox_arguments(&relative_root),
        Err(StdioError::Unusable(_))
    ));
    let mut relative_data = spec();
    relative_data.plugin_data = PathBuf::from("plugins/data");
    assert!(matches!(
        sandbox_arguments(&relative_data),
        Err(StdioError::Unusable(_))
    ));
    let mut relative_cwd = spec();
    relative_cwd.cwd = PathBuf::from("plugins/data");
    assert!(matches!(
        sandbox_arguments(&relative_cwd),
        Err(StdioError::Unusable(_))
    ));
    // The filesystem root would mount the whole machine.
    let mut rooted = spec();
    rooted.plugin_root = PathBuf::from("/");
    assert!(matches!(
        sandbox_arguments(&rooted),
        Err(StdioError::Unusable(_))
    ));

    // A working directory inside the package is accepted.
    let inside = root.path().join("work");
    std::fs::create_dir(&inside).unwrap();
    let mut contained = spec();
    contained.cwd = inside;
    assert!(sandbox_arguments(&contained).is_ok());

    // A package directory that is the Space's home would mount the home
    // itself; the normal layout mounts a subtree inside it.
    let mut mounting_home = spec();
    mounting_home.plugin_root = mounting_home.space_home.clone();
    mounting_home.cwd = mounting_home.plugin_data.clone();
    assert!(matches!(
        sandbox_arguments(&mounting_home),
        Err(StdioError::Unusable(_))
    ));
}

/// A Space home a system mount would expose refuses the launch with a fixed
/// reason, before any argument is built; a normal home launches.
#[cfg(target_os = "linux")]
#[test]
fn a_space_home_inside_a_system_mount_is_refused() {
    // The documented case, through the pure check: a home under a system
    // directory the sandbox mounts read-only.
    let error = check_space_home(
        Path::new("/usr/local/share/neha-home"),
        &[PathBuf::from("/usr/local")],
    )
    .expect_err("a home under a mounted system directory is refused");
    assert!(matches!(error, StdioError::SandboxUnavailable(_)));

    // The same relation on directories a test may create: under, equal to,
    // and around the mount all expose at least the home's subtree.
    let mount = TempDir::new().unwrap();
    let home = mount.path().join("neha-home");
    assert!(matches!(
        check_space_home(&home, &[mount.path().to_path_buf()]),
        Err(StdioError::SandboxUnavailable(_))
    ));
    assert!(matches!(
        check_space_home(mount.path(), &[mount.path().to_path_buf()]),
        Err(StdioError::SandboxUnavailable(_))
    ));
    assert!(matches!(
        check_space_home(mount.path(), &[mount.path().join("usr")]),
        Err(StdioError::SandboxUnavailable(_))
    ));

    // A home under none of the mounts is a normal launch.
    let (_root, _data, _home, spec) = linux_spec();
    assert!(sandbox_arguments(&spec).is_ok());

    // Through the whole launcher, with the documented path: the machine's
    // own `/usr/local` mount would expose a home installed under it.
    if Path::new("/usr/local").is_dir() {
        let (_root, _data, _home, mut spec) = linux_spec();
        spec.space_home = PathBuf::from("/usr/local/share/neha-home");
        assert!(
            matches!(
                sandbox_arguments(&spec),
                Err(StdioError::SandboxUnavailable(_))
            ),
            "a spec whose home is under a system mount refuses the launch"
        );
    }
}

/// A link inside the data directory never moves the working directory, or
/// a first launch's directories, outside the data root.
#[cfg(target_os = "linux")]
#[test]
fn a_working_directory_through_an_escaping_link_is_refused() {
    let (_root, _data, _home, mut spec) = linux_spec();
    let data = spec.plugin_data.clone();
    let outside = TempDir::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), data.join("escape")).unwrap();
    spec.cwd = data.join("escape").join("work");

    let error = prepare_launch(&spec).expect_err("a link out of the data root is refused");
    assert!(
        matches!(&error, StdioError::SandboxUnavailable(reason) if reason == WORKING_DIRECTORY_ESCAPES),
        "{error:?}"
    );
    assert_eq!(
        std::fs::read_dir(outside.path()).unwrap().count(),
        0,
        "the launcher creates nothing outside the data root"
    );
    assert!(
        !data.join("escape").join("work").exists(),
        "the link is refused, never followed"
    );
}

/// A missing data-rooted working directory is created a component at a
/// time, all of it inside the data root.
#[cfg(target_os = "linux")]
#[test]
fn a_missing_data_working_directory_is_created_inside_its_root() {
    let (_root, _data, _home, mut spec) = linux_spec();
    let data = spec.plugin_data.clone();
    spec.cwd = data.join("work").join("nested");

    prepare_launch(&spec).expect("a data-rooted working directory is created");

    assert!(data.join("work").join("nested").is_dir());
}

/// Two launches that create the same missing component both succeed.
///
/// The walk classifies a component as missing and then creates it: the
/// second launch to reach `mkdirat` is answered `EEXIST`, which is the
/// directory the first one made, not a failure. The create step is called
/// twice here to simulate the two creators at the one call they race on.
#[cfg(target_os = "linux")]
#[test]
fn creating_a_data_working_directory_component_twice_is_not_a_failure() {
    let root = TempDir::new().unwrap();
    let directory = rustix::fs::openat(
        rustix::fs::CWD,
        root.path(),
        rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .expect("the temporary root opens");
    let name = Path::new("work");

    create_data_component(&directory, name).expect("the first launch creates it");
    create_data_component(&directory, name)
        .expect("the second launch is answered EEXIST, not a failure");

    assert!(root.path().join("work").is_dir());

    // Accepting `EEXIST` is not accepting the component: a file another
    // creator left is refused by the `openat` the walk enters it with.
    std::fs::write(root.path().join("file"), b"not a directory").unwrap();
    create_data_component(&directory, Path::new("file"))
        .expect("a component that is already there is not created twice");
    assert!(
        rustix::fs::openat(
            &directory,
            Path::new("file"),
            rustix::fs::OFlags::DIRECTORY
                | rustix::fs::OFlags::NOFOLLOW
                | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
        .is_err(),
        "a non-directory component is still refused when the walk opens it"
    );
}

/// A link is refused even when it stays inside the data root: the walk
/// never follows one, so another process cannot turn a checked directory
/// into a path outside the root between two steps.
#[cfg(target_os = "linux")]
#[test]
fn a_link_inside_the_data_root_is_refused() {
    let (_root, _data, _home, mut spec) = linux_spec();
    let data = spec.plugin_data.clone();
    std::fs::create_dir(data.join("actual")).unwrap();
    std::os::unix::fs::symlink(data.join("actual"), data.join("link")).unwrap();
    spec.cwd = data.join("link").join("work");

    let error = prepare_launch(&spec).expect_err("a link is a fixed refusal");
    assert!(
        matches!(&error, StdioError::SandboxUnavailable(reason) if reason == WORKING_DIRECTORY_ESCAPES),
        "{error:?}"
    );
    assert!(
        !data.join("actual").join("work").exists(),
        "the launcher creates nothing through a link"
    );
}

/// A component a first launch would create is there as a regular file: the
/// walk refuses it and creates nothing below it.
#[cfg(target_os = "linux")]
#[test]
fn a_data_working_directory_component_that_is_a_file_is_refused() {
    let (_root, _data, _home, mut spec) = linux_spec();
    let data = spec.plugin_data.clone();
    std::fs::write(data.join("work"), b"not a directory").unwrap();
    spec.cwd = data.join("work").join("nested");

    let error = prepare_launch(&spec).expect_err("a file is not a working-directory component");
    assert!(
        matches!(&error, StdioError::Unusable(reason) if reason == WORKING_DIRECTORY_MISSING),
        "{error:?}"
    );
    assert_eq!(
        std::fs::read_to_string(data.join("work")).unwrap(),
        "not a directory",
        "the file the component names is untouched"
    );
    assert!(!data.join("work").join("nested").exists());
}

/// A listing checks the configured working directory without writing: an
/// existing component must be a directory, and a missing one is left for
/// the first launch to create.
#[cfg(target_os = "linux")]
#[test]
fn a_listing_check_writes_nothing_and_accepts_a_missing_data_directory() {
    let (_root, _data, _home, mut spec) = linux_spec();
    let data = spec.plugin_data.clone();

    // Every component is missing: the first launch creates them, so the
    // row is connected and nothing is written.
    spec.cwd = data.join("work").join("nested");
    check_launch(&spec).expect("a data-rooted working directory may not exist yet");
    assert!(!data.join("work").exists(), "a listing creates nothing");

    // The first component exists and is a directory; the rest are missing.
    std::fs::create_dir(data.join("work")).unwrap();
    check_launch(&spec).expect("the existing part of the working directory is fine");
    assert!(
        !data.join("work").join("nested").exists(),
        "a listing creates nothing"
    );

    // A component that is a regular file is not a directory: the launch
    // would refuse it, so the row is unconnected and the file stays.
    std::fs::write(data.join("work").join("nested"), b"file").unwrap();
    let error = check_launch(&spec).expect_err("a file component leaves the row unconnected");
    assert!(
        matches!(&error, StdioError::Unusable(reason) if reason == WORKING_DIRECTORY_MISSING),
        "{error:?}"
    );

    // A package-rooted working directory must already be there: the check
    // refuses a missing one without writing inside the package.
    let (_root2, _data2, _home2, mut package) = linux_spec();
    package.cwd = package.plugin_root.join("missing");
    let error = check_launch(&package).expect_err("a package-rooted directory must exist");
    assert!(matches!(error, StdioError::Unusable(_)));
    assert!(!package.cwd.exists());
}

/// A package-rooted working directory is published by the install: it must
/// exist, and the launcher never writes inside the package.
#[cfg(target_os = "linux")]
#[test]
fn a_missing_package_working_directory_is_refused_not_created() {
    let (_root, _data, _home, mut spec) = linux_spec();
    spec.cwd = spec.plugin_root.join("missing");

    let error = prepare_launch(&spec).expect_err("a package-rooted working directory must exist");

    assert!(matches!(error, StdioError::Unusable(_)));
    assert!(
        !spec.cwd.exists(),
        "the launcher never writes inside the package"
    );
}

/// The command that starts this machine's bubblewrap, when it has one.
#[cfg(target_os = "linux")]
fn bubblewrap() -> Option<PathBuf> {
    resolve_command("bwrap", Path::new("/")).ok()
}

#[cfg(target_os = "linux")]
#[test]
fn the_sandbox_smoke_check_answers_whether_a_probe_can_start() {
    if bubblewrap().is_none() {
        eprintln!("skipping the sandbox smoke check: bubblewrap is not installed");
        return;
    }
    assert!(
        super::sandbox_smoke(),
        "this environment's sandbox starts a trusted program"
    );
    assert!(
        super::sandbox_smoke(),
        "the answer is cached, so a listing probes once"
    );
    assert!(super::sandbox_available(), "the cheap check still answers");
    // The reason names the sandbox, never a package or a credential, so a
    // row may show it; a machine whose smoke passes needs none, but the
    // fixed text must stay credential-free either way.
    assert!(!super::sandbox_unavailable_reason().is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_sandbox_starts_a_program() {
    if bubblewrap().is_none() {
        eprintln!("skipping the sandbox smoke test: bubblewrap is not installed");
        return;
    }
    let (_root, _data, _home, mut spec) = linux_spec();
    spec.command = true_command();
    let mut command = sandbox_command(&spec).expect("the sandbox command is built");
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let status = command.status().await.expect("bubblewrap starts");
    assert!(status.success(), "the sandbox runs a program: {status}");
}
