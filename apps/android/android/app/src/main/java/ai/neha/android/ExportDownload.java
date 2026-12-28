package ai.neha.android;

import java.io.UnsupportedEncodingException;
import java.net.URLDecoder;
import java.util.Locale;

/**
 * Validates and decodes files the Space page hands to the shell for saving.
 *
 * <p>An export arrives over the write-only {@code nehaExportDownload} channel
 * as a JSON string whose {@code filename}, {@code mimeType}, and {@code base64}
 * fields carry the file; a small non-image {@code data:} link arrives through
 * the WebView's download callback as
 * {@code data:<mime>;name=<encoded name>;base64,<payload>}. Both share one
 * MIME allowlist, one strict base64 decoder with a 2 MiB decoded ceiling, and
 * the shell's filename rules, including replacing any mismatched extension with
 * the MIME type's own so a file never lands named as a script or installer.
 *
 * <p>Plain Java so the security boundary is unit-tested without Android.
 */
final class ExportDownload {

    /** The JavaScript object the shell injects for the active Space. */
    static final String OBJECT_NAME = "nehaExportDownload";

    static final int MAX_DECODED_BYTES = 2 * 1024 * 1024;
    static final int MAX_ENCODED_CHARS = ((MAX_DECODED_BYTES + 2) / 3) * 4;
    static final int MAX_MESSAGE_CHARS = MAX_ENCODED_CHARS + 16_384;
    static final int MAX_DATA_URL_CHARS = MAX_ENCODED_CHARS + 16_384;

    static final class Export {
        final String fileName;
        final String mimeType;
        final byte[] bytes;

        Export(String fileName, String mimeType, byte[] bytes) {
            this.fileName = fileName;
            this.mimeType = mimeType;
            this.bytes = bytes;
        }
    }

    private ExportDownload() {}

    /** The allowlisted MIME types a WebView export may save. */
    static boolean isAllowedMimeType(String mimeType) {
        return extensionFor(mimeType) != null;
    }

    /** The one extension a saved file of {@code mimeType} may carry. */
    static String extensionFor(String mimeType) {
        if (mimeType == null) return null;
        switch (mimeType) {
            case "text/html":
                return "html";
            case "text/csv":
                return "csv";
            case "text/plain":
                return "txt";
            case "text/markdown":
                return "md";
            case "application/json":
                return "json";
            case "application/octet-stream":
                return "neha-bot";
            default:
                return null;
        }
    }

    /**
     * Decodes one validated export message's fields.
     *
     * @throws IllegalArgumentException when the MIME type is not allowlisted,
     *     the payload is malformed or over 2 MiB, or a required field is absent
     */
    static Export message(String filename, String mimeType, String base64, long timestamp) {
        if (filename == null || mimeType == null || base64 == null) throw invalid();
        String normalizedMime = mimeType.trim().toLowerCase(Locale.ROOT);
        if (!isAllowedMimeType(normalizedMime)) throw invalid();
        if (base64.length() > MAX_ENCODED_CHARS) throw invalid();
        byte[] bytes = decodeBase64(base64, 0, base64.length(), MAX_DECODED_BYTES);
        return new Export(fileNameFor(filename, normalizedMime, timestamp), normalizedMime, bytes);
    }

    /**
     * Decodes a small non-image {@code data:} link, preferring its
     * {@code ;name=} parameter over the callback's header name.
     *
     * @throws IllegalArgumentException when the link is not an allowlisted,
     *     base64-encoded payload of at most 2 MiB
     */
    static Export decodeDataUrl(String url, String headerName, long timestamp) {
        if (url == null || url.length() > MAX_DATA_URL_CHARS) throw invalid();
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
            if ("base64".equalsIgnoreCase(parts[index].trim())) base64 = true;
        }
        if (!base64) throw invalid();
        int payloadStart = comma + 1;
        int payloadLength = url.length() - payloadStart;
        if (payloadLength > MAX_ENCODED_CHARS) throw invalid();
        byte[] bytes = decodeBase64(url, payloadStart, payloadLength, MAX_DECODED_BYTES);
        String named = dataName(metadata);
        return new Export(fileNameFor(named != null ? named : headerName, mimeType, timestamp), mimeType, bytes);
    }

    /** The sanitized {@code ;name=} parameter of a data URL, or null. */
    static String dataUrlName(String url) {
        if (url == null || url.length() > MAX_DATA_URL_CHARS) return null;
        if (!url.regionMatches(true, 0, "data:", 0, 5)) return null;
        int comma = url.indexOf(',', 5);
        if (comma < 0) return null;
        return dataName(url.substring(5, comma));
    }

    /** The lower-cased MIME type in a data URL's metadata, or null. */
    static String dataUrlMimeType(String url) {
        if (url == null) return null;
        if (!url.regionMatches(true, 0, "data:", 0, 5)) return null;
        int comma = url.indexOf(',', 5);
        if (comma < 0) return null;
        String metadata = url.substring(5, comma);
        int semicolon = metadata.indexOf(';');
        String mimeType = (semicolon >= 0 ? metadata.substring(0, semicolon) : metadata)
            .trim()
            .toLowerCase(Locale.ROOT);
        return mimeType.isEmpty() ? null : mimeType;
    }

    /**
     * Reduces a caller filename to a safe name carrying the MIME type's own
     * extension, falling back to a timestamped name when none is usable.
     */
    static String fileNameFor(String raw, String mimeType, long timestamp) {
        String extension = extensionFor(mimeType);
        if (extension == null) throw invalid();
        String safe = DownloadName.sanitize(raw);
        if (safe == null) return "neha-export-" + timestamp + "." + extension;
        if (safe.toLowerCase(Locale.ROOT).endsWith("." + extension)) return safe;
        int dot = safe.lastIndexOf('.');
        String stem = dot > 0 ? safe.substring(0, dot) : safe;
        String suffix = "." + extension;
        int maxStem = Math.max(1, DownloadName.MAX_LENGTH - suffix.length());
        stem = DownloadName.prefix(stem, maxStem);
        return (stem.isEmpty() ? "neha-export-" + timestamp : stem) + suffix;
    }

    private static String dataName(String metadata) {
        String[] parts = metadata.split(";", -1);
        for (int index = 1; index < parts.length; index++) {
            String part = parts[index].trim();
            int equals = part.indexOf('=');
            if (equals <= 0) continue;
            if (!"name".equalsIgnoreCase(part.substring(0, equals).trim())) continue;
            try {
                return DownloadName.sanitize(
                    URLDecoder.decode(part.substring(equals + 1), "UTF-8")
                );
            } catch (UnsupportedEncodingException | IllegalArgumentException invalid) {
                return null;
            }
        }
        return null;
    }

    /**
     * Decodes strict base64 without allocating more than {@code maxDecodedBytes}.
     *
     * <p>Shared with {@link DataImageDownload} so both download paths enforce
     * the same alphabet, padding, and pre-allocation length rules.
     */
    static byte[] decodeBase64(String source, int offset, int length, int maxDecodedBytes) {
        if (
            source == null ||
            offset < 0 ||
            length < 0 ||
            maxDecodedBytes < 0 ||
            offset > source.length() - length
        ) {
            throw invalid();
        }
        if (length == 0) return new byte[0];
        if (length % 4 != 0) throw invalid();
        int padding = 0;
        if (source.charAt(offset + length - 1) == '=') {
            padding++;
            if (source.charAt(offset + length - 2) == '=') padding++;
        }
        long decodedLength = ((long) length / 4L) * 3L - padding;
        if (decodedLength < 0 || decodedLength > maxDecodedBytes) throw invalid();
        byte[] output = new byte[(int) decodedLength];
        int written = 0;
        int end = offset + length;
        int lastGroupStart = end - 4;
        for (int index = offset; index < end; index += 4) {
            boolean last = index == lastGroupStart;
            int value0 = sextet(source.charAt(index));
            int value1 = sextet(source.charAt(index + 1));
            if (value0 < 0 || value1 < 0) throw invalid();
            char third = source.charAt(index + 2);
            char fourth = source.charAt(index + 3);
            int value2;
            int value3;
            int groupPadding;
            if (third == '=') {
                if (!last || fourth != '=') throw invalid();
                value2 = 0;
                value3 = 0;
                groupPadding = 2;
            } else {
                value2 = sextet(third);
                if (value2 < 0) throw invalid();
                if (fourth == '=') {
                    if (!last) throw invalid();
                    value3 = 0;
                    groupPadding = 1;
                } else {
                    value3 = sextet(fourth);
                    if (value3 < 0) throw invalid();
                    groupPadding = 0;
                }
            }
            int triple = (value0 << 18) | (value1 << 12) | (value2 << 6) | value3;
            if (written < output.length) output[written++] = (byte) (triple >> 16);
            if (groupPadding < 2 && written < output.length) output[written++] = (byte) (triple >> 8);
            if (groupPadding == 0 && written < output.length) output[written++] = (byte) triple;
        }
        if (written != output.length) throw invalid();
        return output;
    }

    private static int sextet(char character) {
        if (character >= 'A' && character <= 'Z') return character - 'A';
        if (character >= 'a' && character <= 'z') return character - 'a' + 26;
        if (character >= '0' && character <= '9') return character - '0' + 52;
        if (character == '+') return 62;
        if (character == '/') return 63;
        return -1;
    }

    private static IllegalArgumentException invalid() {
        return new IllegalArgumentException("Unsupported download.");
    }
}
