//! Files.
//!
//! A File belongs to the Chat or Group it was sent in, and the Space holds its
//! bytes. A Bot takes a File into its Workspace or delivers one from it.

/// The largest File a Space accepts (100 MB, decimal SI).
///
/// Matches the 100 MB single-request edge body limit common across public
/// proxies and covers everyday long audio recordings, presentations, and
/// scanned documents without requiring chunked upload protocols.
pub const MAX_FILE_BYTES: u64 = 100_000_000;

/// The largest single-file byte buffer copied directly between Computers over
/// the daemon WebSocket or SFTP `transfer_file` channel (32 MiB).
///
/// Kept separate from [`MAX_FILE_BYTES`] so streamed HTTP Space uploads can
/// grow without inflating resident per-Computer WebSocket queue budgets.
pub const MAX_TRANSFER_BYTES: u64 = 32 * 1024 * 1024;

/// The media type a File's name suggests.
///
/// A sender that knows the type states it; this is the default a name alone
/// implies, and the Space uses it for a File a Bot delivers.
#[must_use]
pub fn media_type_for(name: &str) -> &'static str {
    let extension = name
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "txt" | "log" | "md" | "rs" | "ts" | "js" | "py" | "toml" | "yml" | "yaml" | "csv" => {
            "text/plain"
        }
        "json" => "application/json",
        "html" => "text/html",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "webm" => "audio/webm",
        "aac" => "audio/aac",
        _ => "application/octet-stream",
    }
}

/// Whether a digest is a lowercase hexadecimal SHA-256.
#[must_use]
pub fn is_sha256(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// The media types a Card, a client preview, or another inline surface may
/// paint directly: safe raster images only.
///
/// SVG is intentionally absent because it can carry script and share an origin
/// with the Space. This is the single authority for that allowlist.
pub const SAFE_RASTER_MEDIA_TYPES: &[&str] =
    &["image/png", "image/jpeg", "image/webp", "image/gif"];

/// Returns whether one recorded media type is a safe raster image.
///
/// Matching ignores case and parameters, so a recorded
/// `IMAGE/PNG; charset=binary` still passes while `image/svg+xml` and every
/// non-image type stay out.
#[must_use]
pub fn is_safe_raster_image_media_type(media_type: &str) -> bool {
    let normalized = normalized_media_type(media_type);
    SAFE_RASTER_MEDIA_TYPES.contains(&normalized.as_str())
}

/// Returns the media type without parameters, trimmed and lowercased.
#[must_use]
pub fn normalized_media_type(media_type: &str) -> String {
    media_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::is_sha256;

    #[test]
    fn a_name_suggests_a_media_type() {
        use super::media_type_for;
        assert_eq!(media_type_for("notes.txt"), "text/plain");
        assert_eq!(media_type_for("REPORT.CSV"), "text/plain");
        assert_eq!(media_type_for("data.json"), "application/json");
        assert_eq!(media_type_for("scan.PNG"), "image/png");
        assert_eq!(
            media_type_for("report.docx"),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        );
        assert_eq!(
            media_type_for("BUDGET.XLSX"),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        );
        assert_eq!(
            media_type_for("slides.Pptx"),
            "application/vnd.openxmlformats-officedocument.presentationml.presentation"
        );
        assert_eq!(media_type_for("voice.mp3"), "audio/mpeg");
        assert_eq!(media_type_for("VOICE.WAV"), "audio/wav");
        assert_eq!(media_type_for("memo.ogg"), "audio/ogg");
        assert_eq!(media_type_for("memo.m4a"), "audio/mp4");
        assert_eq!(media_type_for("memo.webm"), "audio/webm");
        assert_eq!(media_type_for("memo.AAC"), "audio/aac");
        assert_eq!(media_type_for("macro.docm"), "application/octet-stream");
        assert_eq!(media_type_for("macro.xlsm"), "application/octet-stream");
        assert_eq!(media_type_for("macro.pptm"), "application/octet-stream");
        assert_eq!(media_type_for("archive"), "application/octet-stream");
        assert_eq!(media_type_for("no.extension."), "application/octet-stream");
    }

    #[test]
    fn a_digest_is_sixty_four_lowercase_hex() {
        assert!(is_sha256(&"ab".repeat(32)));
        assert!(!is_sha256(&"AB".repeat(32)));
        assert!(!is_sha256(&"ab".repeat(31)));
        assert!(!is_sha256("not a digest"));
    }

    #[test]
    fn safe_rasters_cover_the_four_paintable_image_types_only() {
        use super::is_safe_raster_image_media_type;
        for media_type in [
            "image/png",
            "image/jpeg",
            "image/webp",
            "image/gif",
            "IMAGE/PNG; charset=binary",
            " image/webp ",
        ] {
            assert!(is_safe_raster_image_media_type(media_type), "{media_type}");
        }
        for media_type in [
            "image/svg+xml",
            "application/pdf",
            "application/octet-stream",
            "text/plain",
            "image/png, text/html",
            "",
        ] {
            assert!(
                !is_safe_raster_image_media_type(media_type),
                "{media_type:?} must not inline"
            );
        }
    }
}
