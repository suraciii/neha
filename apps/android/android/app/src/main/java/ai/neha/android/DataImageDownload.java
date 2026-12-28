package ai.neha.android;

import java.util.Locale;

/**
 * Parses and validates a base64 image {@code data:} URL for saving.
 *
 * <p>Plain Java so the MIME whitelist, encoded and decoded size ceilings,
 * base64 decoding, and file-signature checks are unit-tested without Android.
 * It shares {@link ExportDownload}'s strict base64 decoder, which enforces
 * padding and rejects oversized payloads before allocating, and it ignores
 * other data URL metadata parameters such as the {@code name=} used to carry
 * a filename.
 */
final class DataImageDownload {

    static final int MAX_DECODED_BYTES = 4 * 1024 * 1024;
    static final int MAX_ENCODED_CHARS = 5_600_000;

    static final class Image {
        final byte[] bytes;
        final String mimeType;
        final String extension;

        Image(byte[] bytes, String mimeType, String extension) {
            this.bytes = bytes;
            this.mimeType = mimeType;
            this.extension = extension;
        }

        String fallbackName(long timestamp) {
            return "neha-image-" + timestamp + "." + extension;
        }

        /**
         * Ensures a sanitized caller filename carries the verified image
         * extension (preserving {@code .jpeg} for JPEG), or falls back to a
         * timestamped image filename when absent.
         */
        String fileNameFor(String named, long timestamp) {
            if (named == null || named.isEmpty()) {
                return fallbackName(timestamp);
            }
            String lower = named.toLowerCase(Locale.ROOT);
            if (matchesVerifiedExtension(lower)) {
                return named;
            }
            int dot = named.lastIndexOf('.');
            String stem = dot > 0 ? named.substring(0, dot) : named;
            String suffix = "." + extension;
            int maxStem = Math.max(1, DownloadName.MAX_LENGTH - suffix.length());
            stem = DownloadName.prefix(stem, maxStem);
            return (stem.isEmpty() ? "neha-image" : stem) + suffix;
        }

        private boolean matchesVerifiedExtension(String lowerName) {
            if ("jpg".equals(extension)) {
                return lowerName.endsWith(".jpg") || lowerName.endsWith(".jpeg");
            }
            return lowerName.endsWith("." + extension);
        }
    }

    private DataImageDownload() {}

    /**
     * Decodes a {@code data:image/...;base64,...} URL, ignoring any other
     * metadata parameters such as {@code name=}.
     *
     * @throws IllegalArgumentException when the URL is not a whitelisted,
     *     base64-encoded image whose bytes match its declared type
     */
    static Image decode(String url) {
        if (url == null) throw invalid();
        if (!url.regionMatches(true, 0, "data:", 0, 5)) throw invalid();
        int comma = url.indexOf(',', 5);
        if (comma < 0) throw invalid();
        String metadata = url.substring(5, comma);
        String[] parts = metadata.split(";", -1);
        if (parts.length < 2) throw invalid();
        String mimeType = parts[0].trim().toLowerCase(Locale.ROOT);
        if (!isAllowedMimeType(mimeType)) throw invalid();
        boolean base64 = false;
        for (int index = 1; index < parts.length; index++) {
            if ("base64".equalsIgnoreCase(parts[index].trim())) {
                base64 = true;
            }
        }
        if (!base64) throw invalid();

        int payloadStart = comma + 1;
        int payloadLength = url.length() - payloadStart;
        if (payloadLength <= 0 || payloadLength > MAX_ENCODED_CHARS) throw invalid();
        if (payloadLength % 4 != 0) throw invalid();
        byte[] bytes = ExportDownload.decodeBase64(url, payloadStart, payloadLength, MAX_DECODED_BYTES);
        if (bytes.length == 0) throw invalid();
        String extension = verifiedExtension(bytes, mimeType);
        return new Image(bytes, mimeType, extension);
    }

    private static boolean isAllowedMimeType(String mimeType) {
        return "image/png".equals(mimeType)
            || "image/jpeg".equals(mimeType)
            || "image/webp".equals(mimeType);
    }

    private static String verifiedExtension(byte[] bytes, String mimeType) {
        if ("image/png".equals(mimeType)) {
            if (
                bytes.length >= 8 &&
                (bytes[0] & 0xff) == 0x89 &&
                bytes[1] == 'P' &&
                bytes[2] == 'N' &&
                bytes[3] == 'G' &&
                bytes[4] == 0x0d &&
                bytes[5] == 0x0a &&
                bytes[6] == 0x1a &&
                bytes[7] == 0x0a
            ) {
                return "png";
            }
            throw invalid();
        }
        if ("image/jpeg".equals(mimeType)) {
            if (
                bytes.length >= 3 &&
                (bytes[0] & 0xff) == 0xff &&
                (bytes[1] & 0xff) == 0xd8 &&
                (bytes[2] & 0xff) == 0xff
            ) {
                return "jpg";
            }
            throw invalid();
        }
        if ("image/webp".equals(mimeType)) {
            if (
                bytes.length >= 12 &&
                bytes[0] == 'R' &&
                bytes[1] == 'I' &&
                bytes[2] == 'F' &&
                bytes[3] == 'F' &&
                bytes[8] == 'W' &&
                bytes[9] == 'E' &&
                bytes[10] == 'B' &&
                bytes[11] == 'P'
            ) {
                return "webp";
            }
            throw invalid();
        }
        throw invalid();
    }

    private static IllegalArgumentException invalid() {
        return new IllegalArgumentException("Unsupported image data.");
    }
}
