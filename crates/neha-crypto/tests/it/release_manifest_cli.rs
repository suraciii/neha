use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha_crypto::release_manifest::{
    canonical_manifest_bytes, parse_manifest, signing_key_from_text, verify_manifest,
};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

const SEED: [u8; 32] = [3_u8; 32];
const ARTIFACT_BYTES: &[u8] = b"fake release archive bytes";

fn command() -> Command {
    Command::new(env!("CARGO_BIN_EXE_neha-release-manifest"))
}

fn path_text(path: &Path) -> &str {
    path.to_str().expect("test paths are UTF-8")
}

fn run(args: &[&str]) -> Output {
    command()
        .args(args)
        .output()
        .expect("neha-release-manifest starts")
}

fn success(output: &Output, what: &str) {
    assert!(
        output.status.success(),
        "{what} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn seed_text(seed: &[u8; 32]) -> String {
    URL_SAFE_NO_PAD.encode(seed)
}

fn manifest_inputs(directory: &TempDir) -> (String, String) {
    let archive = directory.path().join("neha-v2026.12.1-linux-x86_64.tar.gz");
    fs::write(&archive, ARTIFACT_BYTES).unwrap();
    let source = directory.path().join("computer.rs");
    fs::write(
        &source,
        "// pub const CHANNEL_VERSION: u32 = 99;\npub const CHANNEL_VERSION: u32 = 28;\npub const MIN_CHANNEL_VERSION: u32 = 27;\n",
    )
    .unwrap();
    (
        path_text(&archive).to_owned(),
        path_text(&source).to_owned(),
    )
}

#[test]
fn make_sign_verify_and_tamper_rejection_round_trip() {
    let directory = TempDir::new().unwrap();
    let (archive, source) = manifest_inputs(&directory);
    let manifest_path = directory.path().join("manifest.json");
    let signature_path = directory.path().join("manifest.json.sig");
    let tampered_path = directory.path().join("tampered.json");
    let artifact_spec = format!("x86_64-unknown-linux-gnu/cli={archive}");

    let output = run(&[
        "make",
        "--version",
        "2026.12.1",
        "--build-id",
        "0aa5fbe46f11",
        "--published-at",
        "2026-12-22T09:00:00Z",
        "--channel-source",
        &source,
        "--output",
        path_text(&manifest_path),
        "--artifact",
        &artifact_spec,
    ]);
    success(&output, "make");

    let bytes = fs::read(&manifest_path).unwrap();
    let manifest = parse_manifest(&bytes).unwrap();
    assert_eq!(manifest.version, "2026.12.1");
    assert_eq!(manifest.build_id, "0aa5fbe46f11");
    assert_eq!(manifest.channel_version, 28);
    assert_eq!(manifest.min_channel_version, 27);
    assert_eq!(manifest.published_at, "2026-12-22T09:00:00Z");
    assert_eq!(bytes, canonical_manifest_bytes(&manifest).unwrap());
    let artifact = &manifest.artifacts["x86_64-unknown-linux-gnu/cli"];
    assert_eq!(artifact.filename, "neha-v2026.12.1-linux-x86_64.tar.gz");
    assert_eq!(
        artifact.sha256,
        Sha256::digest(ARTIFACT_BYTES)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    assert_eq!(artifact.size, u64::try_from(ARTIFACT_BYTES.len()).unwrap());

    // Signing requires an explicit key; the environment does not leak in.
    let unsigned = command()
        .args([
            "sign",
            path_text(&manifest_path),
            path_text(&signature_path),
        ])
        .env_remove("NEHA_RELEASE_SIGNING_KEY")
        .output()
        .unwrap();
    assert!(
        !unsigned.status.success(),
        "signing without a key must fail"
    );

    let seed = seed_text(&SEED);
    let output = command()
        .args([
            "sign",
            path_text(&manifest_path),
            path_text(&signature_path),
        ])
        .env("NEHA_RELEASE_SIGNING_KEY", &seed)
        .output()
        .unwrap();
    success(&output, "sign");
    let signature = fs::read_to_string(&signature_path).unwrap();
    assert_eq!(
        URL_SAFE_NO_PAD.decode(signature.trim()).unwrap().len(),
        64,
        "the signature file holds one base64url Ed25519 signature"
    );

    let signing_key = signing_key_from_text(&seed).unwrap();
    verify_manifest(&manifest, &signature, &signing_key.verifying_key()).unwrap();
    let public_key = URL_SAFE_NO_PAD.encode(signing_key.verifying_key().to_bytes());
    let output = run(&[
        "verify",
        path_text(&manifest_path),
        path_text(&signature_path),
        "--pubkey",
        &public_key,
    ]);
    success(&output, "verify with --pubkey");

    let without_key = run(&[
        "verify",
        path_text(&manifest_path),
        path_text(&signature_path),
    ]);
    assert!(
        !without_key.status.success(),
        "a test signature must not verify against the unconfigured official key"
    );

    let mut tampered = manifest.clone();
    tampered.version = "2026.12.2".to_owned();
    fs::write(&tampered_path, canonical_manifest_bytes(&tampered).unwrap()).unwrap();
    let output = run(&[
        "verify",
        path_text(&tampered_path),
        path_text(&signature_path),
        "--pubkey",
        &public_key,
    ]);
    assert!(
        !output.status.success(),
        "tampering with the manifest must fail verification"
    );
}

#[test]
fn make_reads_the_authoritative_workspace_channel_constants() {
    let directory = TempDir::new().unwrap();
    let archive = directory.path().join("artifact.tar.gz");
    fs::write(&archive, b"archive").unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("crates/neha/src/computer.rs");
    assert!(source.is_file(), "missing {}", source.display());
    let manifest_path = directory.path().join("manifest.json");
    let artifact_spec = format!("x86_64-unknown-linux-gnu/cli={}", path_text(&archive));
    let output = run(&[
        "make",
        "--version",
        "2026.12.1",
        "--build-id",
        "0aa5fbe46f11",
        "--published-at",
        "2026-12-22T09:00:00Z",
        "--channel-source",
        path_text(&source),
        "--output",
        path_text(&manifest_path),
        "--artifact",
        &artifact_spec,
    ]);
    success(&output, "make with workspace constants");
    let manifest = parse_manifest(&fs::read(&manifest_path).unwrap()).unwrap();
    assert!(manifest.min_channel_version >= 1);
    assert!(manifest.min_channel_version <= manifest.channel_version);
}
