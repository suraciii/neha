//! The stored form of an installed Plugin package.
//!
//! The record pins the digest of the package's file map. The File store names
//! that archive by the same digest under `plugins/<digest>.tar.gz`; the archive
//! bytes have their own SHA-256 and are not the record's identity. Entries are
//! sorted, carry fixed metadata, and share one `package/` root so extraction
//! cannot mistake a package directory for a repository wrapper.

use std::collections::BTreeMap;
use std::io::Write as _;

use flate2::Compression;

use super::{
    MAX_PACKAGE_BYTES, MAX_PACKAGE_ENTRIES, MAX_PACKAGE_FILE_BYTES, MAX_PACKAGE_FILES, PluginError,
    extract_archive,
};

/// Encodes one validated package deterministically.
///
/// The same limits a stored archive is decoded with apply before anything is
/// written: at most [`MAX_PACKAGE_FILES`] files (and [`MAX_PACKAGE_ENTRIES`]
/// entries), each at most [`MAX_PACKAGE_FILE_BYTES`] bytes, and
/// [`MAX_PACKAGE_BYTES`] in all. A package past a limit is refused instead of
/// being stored as an archive that can never be read back.
pub fn encode(files: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, PluginError> {
    validate_file_tree(files)?;
    validate_limits(files)?;
    let mut archive = tar::Builder::new(Vec::new());
    for (path, bytes) in files {
        validate_path(path)?;
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        // A package is data: nothing in it is published as an executable, so
        // every file is stored private and read-only.
        header.set_mode(0o600);
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        header.set_username("").map_err(archive_error)?;
        header.set_groupname("").map_err(archive_error)?;
        header.set_entry_type(tar::EntryType::Regular);
        header.set_cksum();
        archive
            .append_data(&mut header, format!("package/{path}"), bytes.as_slice())
            .map_err(archive_error)?;
    }
    let tar = archive.into_inner().map_err(archive_error)?;
    let mut gzip = flate2::GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), Compression::default());
    gzip.write_all(&tar).map_err(archive_error)?;
    gzip.finish().map_err(archive_error)
}

/// Decodes one stored archive into the file map its digest names.
pub fn decode(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    extract_archive(bytes, &mut Vec::new())
}

/// Rejects a file map past the limits a stored package is decoded with.
///
/// Encoding and extraction are two readers of one package shape; checking the
/// same file count, per-file size, and total size before storing keeps them
/// symmetric, so an archive written here is one [`decode`] can read back.
fn validate_limits(files: &BTreeMap<String, Vec<u8>>) -> Result<(), PluginError> {
    if files.len() > MAX_PACKAGE_ENTRIES {
        return Err(PluginError::TooLarge(format!(
            "a package carries more than {MAX_PACKAGE_ENTRIES} entries"
        )));
    }
    if files.len() > MAX_PACKAGE_FILES {
        return Err(PluginError::TooLarge(format!(
            "a package carries more than {MAX_PACKAGE_FILES} files"
        )));
    }
    let mut total = 0_u64;
    for (path, bytes) in files {
        let size = bytes.len() as u64;
        if size > MAX_PACKAGE_FILE_BYTES {
            return Err(PluginError::TooLarge(format!(
                "the package file `{path}` is more than {MAX_PACKAGE_FILE_BYTES} bytes"
            )));
        }
        total = total.saturating_add(size);
        if total > MAX_PACKAGE_BYTES {
            return Err(PluginError::TooLarge(format!(
                "a package is more than {MAX_PACKAGE_BYTES} bytes"
            )));
        }
    }

    Ok(())
}

/// Rejects a file map where one file is also another file's parent.
fn validate_file_tree(files: &BTreeMap<String, Vec<u8>>) -> Result<(), PluginError> {
    for path in files.keys() {
        let mut prefix = String::new();
        let parts: Vec<_> = path.split('/').collect();
        for (index, part) in parts.iter().enumerate() {
            if index > 0 && files.contains_key(prefix.as_str()) {
                return Err(PluginError::Archive(format!(
                    "the package file `{prefix}` is also a directory"
                )));
            }
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
        }
    }

    Ok(())
}

/// Whether one slash-separated part of a package path names one file name.
fn validate_path(path: &str) -> Result<(), PluginError> {
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
            return Err(PluginError::Escape(
                "a package path is not a relative file path".to_owned(),
            ));
        }
        let mut components = std::path::Path::new(part).components();
        if !matches!(components.next(), Some(std::path::Component::Normal(_)))
            || components.next().is_some()
        {
            return Err(PluginError::Escape(
                "a package path is not a relative file path".to_owned(),
            ));
        }
    }

    Ok(())
}

fn archive_error(error: std::io::Error) -> PluginError {
    PluginError::Archive(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{decode, encode};
    use crate::plugins::{
        MAX_PACKAGE_BYTES, MAX_PACKAGE_ENTRIES, MAX_PACKAGE_FILE_BYTES, MAX_PACKAGE_FILES,
        PluginError,
    };

    fn files() -> std::collections::BTreeMap<String, Vec<u8>> {
        std::collections::BTreeMap::from([
            (
                "plugin.json".to_owned(),
                format!(
                    "{{\"$schema\":\"{}\",\"name\":\"fixture\"}}",
                    crate::plugins::PLUGIN_SCHEMA
                )
                .into_bytes(),
            ),
            ("bin/server".to_owned(), b"#!/bin/sh\n".to_vec()),
        ])
    }

    #[test]
    fn a_stored_archive_is_deterministic_and_round_trips_its_digest() {
        let files = files();
        let first = encode(&files).unwrap();
        let second = encode(&files).unwrap();

        assert_eq!(first, second, "the same package has the same archive bytes");
        assert_eq!(decode(&first).unwrap(), files);
        assert_eq!(
            crate::plugins::digest(&decode(&first).unwrap()),
            crate::plugins::digest(&files)
        );
        let decoder = flate2::read::GzDecoder::new(first.as_slice());
        let mut archive = tar::Archive::new(decoder);
        let mut paths = Vec::new();
        for entry in archive.entries().unwrap() {
            let entry = entry.unwrap();
            let path = entry.path().unwrap().to_string_lossy().into_owned();
            let header = entry.header();
            assert_eq!(header.mtime().unwrap(), 0);
            assert_eq!(header.uid().unwrap(), 0);
            assert_eq!(header.gid().unwrap(), 0);
            assert_eq!(
                header.mode().unwrap(),
                0o600,
                "a package file is stored private and executable-free: {path}"
            );
            paths.push(path);
        }
        assert_eq!(paths, ["package/bin/server", "package/plugin.json"]);
    }

    #[test]
    fn a_file_cannot_also_be_a_directory() {
        let files = std::collections::BTreeMap::from([
            ("a".to_owned(), b"file".to_vec()),
            ("a/b".to_owned(), b"child".to_vec()),
        ]);

        assert!(encode(&files).is_err());
    }

    #[test]
    fn an_archive_is_not_written_past_the_stored_limits() {
        let per_file = MAX_PACKAGE_FILE_BYTES as usize;
        let oversized =
            std::collections::BTreeMap::from([("big".to_owned(), vec![0_u8; per_file + 1])]);
        let error = encode(&oversized).unwrap_err();
        assert!(matches!(error, PluginError::TooLarge(_)), "{error}");
        assert!(error.to_string().contains("bytes"), "{error}");

        let many: std::collections::BTreeMap<_, _> = (0..MAX_PACKAGE_FILES + 1)
            .map(|index| (format!("f{index}"), Vec::new()))
            .collect();
        let error = encode(&many).unwrap_err();
        assert!(matches!(error, PluginError::TooLarge(_)), "{error}");
        assert!(error.to_string().contains("files"), "{error}");

        let too_many_entries: std::collections::BTreeMap<_, _> = (0..MAX_PACKAGE_ENTRIES + 1)
            .map(|index| (format!("f{index}"), Vec::new()))
            .collect();
        let error = encode(&too_many_entries).unwrap_err();
        assert!(matches!(error, PluginError::TooLarge(_)), "{error}");
        assert!(error.to_string().contains("entries"), "{error}");

        let count = (MAX_PACKAGE_BYTES as usize / per_file) + 1;
        let total: std::collections::BTreeMap<_, _> = (0..count)
            .map(|index| (format!("f{index}"), vec![0_u8; per_file]))
            .collect();
        let error = encode(&total).unwrap_err();
        assert!(matches!(error, PluginError::TooLarge(_)), "{error}");
        assert!(
            error.to_string().contains(&MAX_PACKAGE_BYTES.to_string()),
            "{error}"
        );

        // A package at the bounds encodes and decodes back to the same files.
        let at_bound = std::collections::BTreeMap::from([
            ("a".to_owned(), vec![1_u8; per_file]),
            ("b".to_owned(), b"small".to_vec()),
        ]);
        let encoded = encode(&at_bound).unwrap();
        assert_eq!(decode(&encoded).unwrap(), at_bound);
    }
}
