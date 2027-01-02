use super::{clean_machine_name, detected_machine_name_from, next_step};

#[test]
fn a_detected_machine_name_prefers_the_computer_name_and_falls_back_to_the_hostname() {
    assert_eq!(
        detected_machine_name_from(Some("Ada's MacBook Pro"), Some("ada-mbp.local")),
        Some("Ada's MacBook Pro".to_owned())
    );
    assert_eq!(
        detected_machine_name_from(None, Some("ada-mbp.local")),
        Some("ada-mbp".to_owned())
    );
    assert_eq!(
        detected_machine_name_from(Some(" \t\n "), Some("ada-mbp.local")),
        Some("ada-mbp".to_owned()),
        "a blank Computer Name is not a name"
    );
    assert_eq!(
        detected_machine_name_from(Some("\u{0}\u{1b}\u{7f}"), None),
        None,
        "a control-only Computer Name is not a name"
    );
    assert_eq!(detected_machine_name_from(None, None), None);
}

#[test]
fn a_machine_name_is_control_free_bounded_and_never_blank() {
    assert_eq!(clean_machine_name("  plu\nto\t").as_deref(), Some("pluto"));
    assert_eq!(clean_machine_name("pluto.local").as_deref(), Some("pluto"));
    assert_eq!(clean_machine_name("pluto.local ").as_deref(), Some("pluto"));
    assert_eq!(clean_machine_name(".local"), None);
    assert_eq!(clean_machine_name("   "), None);
    let name = clean_machine_name(&"機".repeat(100)).unwrap();
    assert_eq!(name.chars().count(), 64);
    assert_eq!(clean_machine_name(&"a".repeat(100)).unwrap().len(), 64);
}

#[test]
fn the_next_step_offers_the_service_only_on_linux() {
    let url = "https://neha.example.com";
    assert_eq!(
        next_step(url, true),
        "Next: run `neha computer service install --space https://neha.example.com` \
             (or `neha computer service restart` if already installed), or \
             `neha computer run --space https://neha.example.com`."
    );
    assert_eq!(
        next_step(url, false),
        "Next: run `neha computer run --space https://neha.example.com`."
    );
}
