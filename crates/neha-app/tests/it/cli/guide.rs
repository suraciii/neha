//! `neha guide` prints the guide compiled into the binary.
//!
//! No Space runs, no credential exists, and the Space URL is unusable: a guide
//! is read from the binary, never from the Workspace or the network.

use super::*;

/// The text one reference body prints: the embedded body plus its newline.
fn body_text(body: &str) -> String {
    let mut text = body.to_owned();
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
    assert_eq!(
        String::from_utf8_lossy(&listed.stdout),
        neha::guides::index_text(),
        "the index names the guide, its references, and how to print one"
    );

    let index = cli_with_env(&home, &credential, &["guide", "neha:doc"], &offline);
    assert!(
        index.status.success(),
        "{}",
        String::from_utf8_lossy(&index.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&index.stdout),
        neha::guides::topic_text(neha::guides::GuideTopic::Guide(&neha::guides::DOC)),
        "neha:doc prints its index body with the full reference list"
    );

    for reference in neha::guides::DOC.references {
        let printed = cli_with_env(&home, &credential, &["guide", reference.name], &offline);
        assert!(
            printed.status.success(),
            "{}: {}",
            reference.name,
            String::from_utf8_lossy(&printed.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&printed.stdout),
            body_text(reference.body),
            "{} prints its embedded body",
            reference.name
        );
    }

    for name in ["neha:missing", "missing"] {
        let refused = cli_with_env(&home, &credential, &["guide", name], &offline);
        assert_eq!(refused.status.code(), Some(2), "a usage error: {name}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(stderr.contains(neha::guides::DOC.name), "{stderr}");
        for reference in neha::guides::DOC.references {
            assert!(stderr.contains(reference.name), "{stderr}");
        }
    }
}
