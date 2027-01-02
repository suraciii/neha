use std::path::Path;

use super::{session_name, terminal_name_from_path};

#[test]
fn a_cli_session_name_keeps_the_machine_first() {
    assert_eq!(session_name("pluto", "pts-2"), "pluto · pts-2");
    assert_eq!(session_name("pluto", "dsh"), "pluto · dsh");
}

#[test]
fn a_cli_session_name_is_control_free_and_at_most_256_bytes() {
    let name = session_name("plu\nto", "dsh\t2");
    assert_eq!(name, "pluto · dsh2");
    let name = session_name("pluto", &"終".repeat(200));
    assert!(name.len() <= 256, "{} bytes", name.len());
    assert!(!name.chars().any(char::is_control));
    let name = session_name(&"機".repeat(100), "dsh");
    assert!(name.len() <= 256, "{} bytes", name.len());
    assert!(name.ends_with(" · dsh"), "{name}");
}

#[test]
fn a_terminal_path_names_the_device_under_dev() {
    assert_eq!(
        terminal_name_from_path(Path::new("/dev/pts/2")),
        Some("pts/2")
    );
    assert_eq!(
        terminal_name_from_path(Path::new("/dev/tty1")),
        Some("tty1")
    );
    assert_eq!(terminal_name_from_path(Path::new("/dev/null")), None);
    assert_eq!(terminal_name_from_path(Path::new("/tmp/pts/2")), None);
}
