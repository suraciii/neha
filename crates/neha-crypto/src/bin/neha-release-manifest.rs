//! Builds, signs, and verifies signed Neha release manifests.
//!
//! `sign` reads `NEHA_RELEASE_SIGNING_KEY` (a 32-byte Ed25519 seed in
//! base64url without padding or 64 hex characters). `verify` checks a
//! signature against `--pubkey` (base64url or hex) or the built-in official
//! release key. `make` reads the channel protocol window from the authoritative
//! Rust constants in `crates/neha/src/computer.rs` so a release manifest never
//! hand-copies protocol numbers.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use neha_crypto::release_manifest::{
    ReleaseArtifact, ReleaseManifest, canonical_manifest_bytes, parse_manifest, sign_manifest,
    signing_key_from_text, verify_manifest, verify_official_manifest, verifying_key_from_text,
};
use sha2::{Digest as _, Sha256};

const USAGE: &str = "\
usage:
  neha-release-manifest sign <manifest.json> <signature-out>
  neha-release-manifest verify <manifest.json> <signature-file> [--pubkey <key>]
  neha-release-manifest make --version <version> --build-id <id>
      --published-at <rfc3339> --channel-source <crates/neha/src/computer.rs>
      --output <manifest.json> --artifact <target_triple>/<kind>=<archive> [...]";

fn main() -> ExitCode {
    let args = match env::args_os()
        .skip(1)
        .map(|arg| arg.into_string())
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(args) => args,
        Err(_) => {
            eprintln!("neha-release-manifest: arguments must be UTF-8");
            return ExitCode::FAILURE;
        }
    };
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("neha-release-manifest: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let Some((command, rest)) = args.split_first() else {
        return Err(format!("missing command\n{USAGE}"));
    };
    match command.as_str() {
        "sign" => sign(rest),
        "verify" => verify(rest),
        "make" => make(rest),
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => Err(format!("unknown command {other:?}\n{USAGE}")),
    }
}

fn sign(args: &[String]) -> Result<(), String> {
    let [manifest_path, signature_out] = args else {
        return Err("usage: neha-release-manifest sign <manifest.json> <signature-out>".to_owned());
    };
    let manifest = read_manifest(manifest_path)?;
    let key_text = env::var("NEHA_RELEASE_SIGNING_KEY")
        .map_err(|_| "NEHA_RELEASE_SIGNING_KEY is not set".to_owned())?;
    if key_text.trim().is_empty() {
        return Err("NEHA_RELEASE_SIGNING_KEY is empty".to_owned());
    }
    let signing_key = signing_key_from_text(&key_text)
        .map_err(|error| format!("NEHA_RELEASE_SIGNING_KEY: {error}"))?;
    let signature = sign_manifest(&manifest, &signing_key).map_err(|error| error.to_string())?;
    verify_manifest(&manifest, &signature, &signing_key.verifying_key())
        .map_err(|error| format!("signed manifest does not verify: {error}"))?;
    fs::write(signature_out, format!("{signature}\n"))
        .map_err(|error| format!("cannot write {signature_out}: {error}"))?;
    Ok(())
}

fn verify(args: &[String]) -> Result<(), String> {
    let mut positional = Vec::new();
    let mut pubkey = None;
    let mut iter = args.iter();
    while let Some(argument) = iter.next() {
        match argument.as_str() {
            "--pubkey" => {
                if pubkey.is_some() {
                    return Err("--pubkey may be given only once".to_owned());
                }
                let value = iter
                    .next()
                    .ok_or_else(|| "--pubkey requires a value".to_owned())?;
                pubkey = Some(value.clone());
            }
            other if other.starts_with("--") => {
                return Err(format!("unknown flag {other:?}\n{USAGE}"));
            }
            other => positional.push(other.to_owned()),
        }
    }
    let [manifest_path, signature_path] = positional.as_slice() else {
        return Err(
            "usage: neha-release-manifest verify <manifest.json> <signature-file> [--pubkey <key>]"
                .to_owned(),
        );
    };
    let manifest = read_manifest(manifest_path)?;
    let signature = fs::read_to_string(signature_path)
        .map_err(|error| format!("cannot read {signature_path}: {error}"))?;
    if let Some(pubkey) = pubkey {
        let verifying_key =
            verifying_key_from_text(&pubkey).map_err(|error| format!("--pubkey: {error}"))?;
        verify_manifest(&manifest, &signature, &verifying_key)
            .map_err(|error| error.to_string())?;
    } else {
        verify_official_manifest(&manifest, &signature).map_err(|error| error.to_string())?;
    }
    println!("verified {}", manifest.version);
    Ok(())
}

fn make(args: &[String]) -> Result<(), String> {
    let mut version = None;
    let mut build_id = None;
    let mut published_at = None;
    let mut channel_source = None;
    let mut output = None;
    let mut artifacts = Vec::new();
    let mut iter = args.iter();
    while let Some(argument) = iter.next() {
        match argument.as_str() {
            "--version" => version = Some(next_value(&mut iter, argument)?),
            "--build-id" => build_id = Some(next_value(&mut iter, argument)?),
            "--published-at" => published_at = Some(next_value(&mut iter, argument)?),
            "--channel-source" => channel_source = Some(next_value(&mut iter, argument)?),
            "--output" => output = Some(next_value(&mut iter, argument)?),
            "--artifact" => artifacts.push(next_value(&mut iter, argument)?),
            other => return Err(format!("unknown argument {other:?}\n{USAGE}")),
        }
    }
    let version = required(version, "--version")?;
    let build_id = required(build_id, "--build-id")?;
    let published_at = required(published_at, "--published-at")?;
    let channel_source = required(channel_source, "--channel-source")?;
    let output = required(output, "--output")?;
    if artifacts.is_empty() {
        return Err("at least one --artifact is required".to_owned());
    }

    let source = fs::read_to_string(&channel_source)
        .map_err(|error| format!("cannot read {channel_source}: {error}"))?;
    let (channel_version, min_channel_version) =
        parse_channel_versions(&source).map_err(|error| format!("{channel_source}: {error}"))?;

    let mut manifest_artifacts = BTreeMap::new();
    for spec in artifacts {
        let Some((key, archive)) = spec.split_once('=') else {
            return Err(format!(
                "--artifact must be <target_triple>/<kind>=<archive>, got {spec:?}"
            ));
        };
        let filename = Path::new(archive)
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("artifact {archive:?} has no filename"))?;
        let bytes = fs::read(archive)
            .map_err(|error| format!("cannot read artifact {archive}: {error}"))?;
        let size =
            u64::try_from(bytes.len()).map_err(|_| format!("artifact {archive} is too large"))?;
        let digest = Sha256::digest(&bytes);
        let sha256 = digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        if manifest_artifacts
            .insert(
                key.to_owned(),
                ReleaseArtifact {
                    filename: filename.to_owned(),
                    sha256,
                    size,
                },
            )
            .is_some()
        {
            return Err(format!("duplicate artifact key {key:?}"));
        }
    }

    let manifest = ReleaseManifest {
        version,
        build_id,
        channel_version,
        min_channel_version,
        published_at,
        artifacts: manifest_artifacts,
    };
    let bytes = canonical_manifest_bytes(&manifest).map_err(|error| error.to_string())?;
    fs::write(&output, bytes).map_err(|error| format!("cannot write {output}: {error}"))?;
    println!(
        "wrote {output} for version {} ({} artifacts)",
        manifest.version,
        manifest.artifacts.len()
    );
    Ok(())
}

fn read_manifest(path: &str) -> Result<ReleaseManifest, String> {
    let bytes = fs::read(path).map_err(|error| format!("cannot read {path}: {error}"))?;
    parse_manifest(&bytes).map_err(|error| format!("{path}: {error}"))
}

fn next_value(iter: &mut std::slice::Iter<'_, String>, flag: &str) -> Result<String, String> {
    iter.next()
        .cloned()
        .ok_or_else(|| format!("{flag} requires a value"))
}

fn required(value: Option<String>, flag: &str) -> Result<String, String> {
    value.ok_or_else(|| format!("missing {flag}\n{USAGE}"))
}

fn parse_channel_versions(source: &str) -> Result<(u32, u32), String> {
    let channel_version = parse_u32_const(source, "CHANNEL_VERSION")?;
    let min_channel_version = parse_u32_const(source, "MIN_CHANNEL_VERSION")?;
    if min_channel_version > channel_version {
        return Err(format!(
            "MIN_CHANNEL_VERSION ({min_channel_version}) exceeds CHANNEL_VERSION ({channel_version})"
        ));
    }
    Ok((channel_version, min_channel_version))
}

fn parse_u32_const(source: &str, name: &str) -> Result<u32, String> {
    let prefix = format!("pub const {name}: u32 = ");
    let mut found = None;
    for line in source.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix(&prefix) else {
            continue;
        };
        let value = rest
            .strip_suffix(';')
            .ok_or_else(|| format!("{name} must end with `;`"))?;
        let value: u32 = value
            .trim()
            .parse()
            .map_err(|_| format!("{name} is not a u32 literal: {value:?}"))?;
        if found.replace(value).is_some() {
            return Err(format!("{name} is defined more than once"));
        }
    }
    found.ok_or_else(|| format!("missing `pub const {name}: u32 = <value>;`"))
}

#[cfg(test)]
mod tests {
    use super::{parse_channel_versions, parse_u32_const};

    #[test]
    fn channel_versions_come_only_from_rust_const_declarations() {
        let source = "\
// pub const CHANNEL_VERSION: u32 = 99;
pub const CHANNEL_VERSION: u32 = 28;
/// doc
pub const MIN_CHANNEL_VERSION: u32 = 27;
";
        assert_eq!(parse_u32_const(source, "CHANNEL_VERSION").unwrap(), 28);
        assert_eq!(parse_channel_versions(source).unwrap(), (28, 27));
    }

    #[test]
    fn malformed_or_missing_channel_constants_fail() {
        assert!(parse_u32_const("pub const CHANNEL_VERSION: u32 = 28", "CHANNEL_VERSION").is_err());
        assert!(parse_u32_const("pub const CHANNEL_VERSION: u32 = x;", "CHANNEL_VERSION").is_err());
        assert!(parse_u32_const("", "CHANNEL_VERSION").is_err());
        assert!(
            parse_channel_versions(
                "pub const CHANNEL_VERSION: u32 = 27;\npub const MIN_CHANNEL_VERSION: u32 = 28;"
            )
            .is_err()
        );
        assert!(
            parse_u32_const(
                "pub const CHANNEL_VERSION: u32 = 28;\npub const CHANNEL_VERSION: u32 = 28;",
                "CHANNEL_VERSION"
            )
            .is_err()
        );
    }
}
