package ai.neha.android;

import java.util.Locale;

/**
 * Parses and validates a base64 image {@code data:} URL for saving.
 *
 * <p>Plain Java so the MIME whitelist, encoded and decoded size ceilings,
 * base64 decoding, and file-signature checks are unit-tested without Android.
 * It deliberately does not use {@code java.util.Base64}, which Android only
 * provides from API 26 while the shell supports API 24 and later.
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
     * Decodes a {@code data:image/...;base64,...} URL.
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
        byte[] bytes = decodeBase64(url, payloadStart, payloadLength);
        if (bytes.length == 0 || bytes.length > MAX_DECODED_BYTES) throw invalid();
        String extension = verifiedExtension(bytes, mimeType);
        return new Image(bytes, mimeType, extension);
    }

    private static boolean isAllowedMimeType(String mimeType) {
        return "image/png".equals(mimeType)
            || "image/jpeg".equals(mimeType)
            || "image/webp".equals(mimeType);
    }

    private static byte[] decodeBase64(String source, int offset, int length) {
        int padding = 0;
        if (source.charAt(offset + length - 1) == '=') {
            padding++;
            if (source.charAt(offset + length - 2) == '=') padding++;
        }
        long decodedLength = ((long) length / 4L) * 3L - padding;
        if (decodedLength <= 0 || decodedLength > MAX_DECODED_BYTES) throw invalid();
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
