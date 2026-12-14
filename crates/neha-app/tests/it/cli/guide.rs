//! `neha guide` prints the guides compiled into the binary.
//!
//! No Space runs, no credential exists, and the Space URL is unusable: a guide
//! is read from the binary, never from the Workspace or the network.

use super::*;

/// The text one guide body prints: the embedded body plus its newline.
fn body_text(guide: &neha::guides::Guide) -> String {
    let mut text = guide.body.to_owned();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

#[test]
fn a_guide_is_printed_without_a_space_or_a_token() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let offline = [
        ("NEHA_SPACE_URL", "http://127.0.0.1:1"),
        ("NEHA_TARGET", "no-such-saved-space"),
    ];

    let listed = cli_with_env(&home, &credential, &["guide"], &offline);
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let listed = String::from_utf8_lossy(&listed.stdout);
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(lines.len(), neha::guides::GUIDES.len());
    for (line, guide) in lines.iter().zip(neha::guides::GUIDES) {
        assert_eq!(*line, format!("{} — {}", guide.name, guide.description));
    }

    for guide in neha::guides::GUIDES {
        let printed = cli_with_env(&home, &credential, &["guide", guide.name], &offline);
        assert!(
            printed.status.success(),
            "{}: {}",
            guide.name,
            String::from_utf8_lossy(&printed.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&printed.stdout),
            body_text(guide),
            "{} prints its embedded body",
            guide.name
        );
    }

    let refused = cli_with_env(&home, &credential, &["guide", "neha:missing"], &offline);
    assert_eq!(refused.status.code(), Some(2), "a usage error");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    for guide in neha::guides::GUIDES {
        assert!(stderr.contains(guide.name), "{stderr}");
    }
}
