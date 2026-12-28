package ai.neha.android;

import java.io.ByteArrayOutputStream;
import java.io.UnsupportedEncodingException;
import java.net.URLDecoder;
import java.nio.ByteBuffer;
import java.nio.CharBuffer;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.CharsetDecoder;
import java.nio.charset.CodingErrorAction;
import java.nio.charset.StandardCharsets;
import java.util.Locale;

/**
 * Resolves a download's file name from a Content-Disposition header.
 *
 * <p>Plain Java so the RFC 6266/8187 rules are unit-tested without Android.
 * Both {@code attachment} and {@code inline} are accepted, a valid
 * {@code filename*} takes priority over {@code filename}, and every accepted
 * name is reduced to one safe base name of at most {@value #MAX_LENGTH}
 * characters while keeping its extension.
 */
final class DownloadName {

    static final int MAX_LENGTH = 180;

    private DownloadName() {}

    /**
     * Returns a safe file name, or null when the header names none or its
     * parameters are malformed.
     */
    static String fromContentDisposition(String header) {
        if (header == null) return null;
        String value = header.trim();
        if (value.isEmpty()) return null;
        int semicolon = value.indexOf(';');
        String type = (semicolon < 0 ? value : value.substring(0, semicolon)).trim();
        if (!type.equalsIgnoreCase("attachment") && !type.equalsIgnoreCase("inline")) return null;

        String extended = null;
        String plain = null;
        int index = semicolon < 0 ? value.length() : semicolon + 1;
        while (index < value.length()) {
            while (index < value.length()) {
                char character = value.charAt(index);
                if (character == ';' || Character.isWhitespace(character)) {
                    index++;
                } else {
                    break;
                }
            }
            if (index >= value.length()) break;
            int nameStart = index;
            while (index < value.length()) {
                char character = value.charAt(index);
                if (character == '=' || character == ';') break;
                index++;
            }
            String name = value.substring(nameStart, index).trim();
            if (index >= value.length() || value.charAt(index) == ';') {
                if (index < value.length()) index++;
                continue;
            }
            index++;
            while (index < value.length() && Character.isWhitespace(value.charAt(index))) index++;
            String parameter;
            if (index < value.length() && value.charAt(index) == '"') {
                index++;
                StringBuilder buffer = new StringBuilder();
                boolean closed = false;
                while (index < value.length()) {
                    char character = value.charAt(index++);
                    if (character == '"') {
                        closed = true;
                        break;
                    }
                    if (character == '\\' && index < value.length()) {
                        buffer.append(value.charAt(index++));
                    } else {
                        buffer.append(character);
                    }
                }
                if (!closed) break;
                parameter = buffer.toString();
                while (index < value.length() && value.charAt(index) != ';') index++;
            } else {
                int valueStart = index;
                while (index < value.length() && value.charAt(index) != ';') index++;
                parameter = value.substring(valueStart, index).trim();
            }
            if (name.equalsIgnoreCase("filename*")) {
                if (extended == null) extended = parameter;
            } else if (name.equalsIgnoreCase("filename")) {
                if (plain == null) plain = parameter;
            }
        }

        String preferred = sanitize(decodeExtended(extended));
        if (preferred != null) return preferred;
        return sanitize(plain);
    }

    /** The direct bridge's download name, including its URL and MIME fallbacks. */
    static String forDirectDownload(String contentDisposition, String path, String extension) {
        String name = fromContentDisposition(contentDisposition);
        if (name == null) name = fromPath(path, extension);
        return name == null ? "download" : name;
    }

    private static String fromPath(String path, String extension) {
        if (path == null) return null;
        String segment = path.substring(path.lastIndexOf('/') + 1);
        int query = segment.indexOf('?');
        if (query >= 0) segment = segment.substring(0, query);
        String name;
        try {
            name = URLDecoder.decode(segment.replace("+", "%2B"), "UTF-8");
        } catch (UnsupportedEncodingException | IllegalArgumentException invalid) {
            name = segment;
        }
        if (extension != null && !extension.isEmpty()
            && !name.toLowerCase(Locale.ROOT).endsWith("." + extension.toLowerCase(Locale.ROOT))) {
            name += "." + extension;
        }
        return sanitize(name);
    }

    private static String decodeExtended(String raw) {
        if (raw == null) return null;
        int charsetEnd = raw.indexOf('\'');
        if (charsetEnd <= 0) return null;
        if (!raw.substring(0, charsetEnd).trim().equalsIgnoreCase("UTF-8")) return null;
        int languageEnd = raw.indexOf('\'', charsetEnd + 1);
        if (languageEnd < 0) return null;
        String encoded = raw.substring(languageEnd + 1);
        ByteArrayOutputStream bytes = new ByteArrayOutputStream(encoded.length());
        for (int index = 0; index < encoded.length(); ) {
            char character = encoded.charAt(index);
            if (character == '%') {
                if (index + 2 >= encoded.length()) return null;
                int high = hex(encoded.charAt(index + 1));
                int low = hex(encoded.charAt(index + 2));
                if (high < 0 || low < 0) return null;
                bytes.write((high << 4) | low);
                index += 3;
            } else if (character < 0x20 || character == 0x7f) {
                return null;
            } else if (character <= 0x7f) {
                bytes.write(character);
                index++;
            } else {
                int codePoint = encoded.codePointAt(index);
                byte[] utf8 = new String(Character.toChars(codePoint)).getBytes(StandardCharsets.UTF_8);
                bytes.write(utf8, 0, utf8.length);
                index += Character.charCount(codePoint);
            }
        }
        CharsetDecoder decoder = StandardCharsets.UTF_8
            .newDecoder()
            .onMalformedInput(CodingErrorAction.REPORT)
            .onUnmappableCharacter(CodingErrorAction.REPORT);
        try {
            CharBuffer decoded = decoder.decode(ByteBuffer.wrap(bytes.toByteArray()));
            return decoded.toString();
        } catch (CharacterCodingException invalid) {
            return null;
        }
    }

    private static int hex(char character) {
        if (character >= '0' && character <= '9') return character - '0';
        if (character >= 'a' && character <= 'f') return character - 'a' + 10;
        if (character >= 'A' && character <= 'F') return character - 'A' + 10;
        return -1;
    }

    /**
     * Reduces a caller-provided name to one safe base name of at most
     * {@value #MAX_LENGTH} characters, or null when nothing safe remains.
     */
    static String sanitize(String raw) {
        if (raw == null) return null;
        String value = raw.trim();
        if (value.isEmpty()) return null;
        int separator = Math.max(value.lastIndexOf('/'), value.lastIndexOf('\\'));
        if (separator >= 0) value = value.substring(separator + 1);
        int start = 0;
        while (start < value.length() && value.charAt(start) == '.') start++;
        value = value.substring(start).trim();
        if (value.isEmpty() || value.equals(".") || value.equals("..")) return null;
        StringBuilder cleaned = new StringBuilder(value.length());
        for (int index = 0; index < value.length(); index++) {
            char character = value.charAt(index);
            if (isIllegal(character)) {
                cleaned.append('_');
            } else {
                cleaned.append(character);
            }
        }
        value = cleaned.toString().trim();
        if (value.isEmpty() || value.equals(".") || value.equals("..")) return null;
        return truncate(value);
    }

    private static boolean isIllegal(char character) {
        int type = Character.getType(character);
        if (
            type == Character.CONTROL ||
            type == Character.FORMAT ||
            type == Character.LINE_SEPARATOR ||
            type == Character.PARAGRAPH_SEPARATOR
        ) {
            return true;
        }
        return character == '/' ||
            character == '\\' ||
            character == ':' ||
            character == '*' ||
            character == '?' ||
            character == '"' ||
            character == '<' ||
            character == '>' ||
            character == '|';
    }

    private static String truncate(String name) {
        if (name.length() <= MAX_LENGTH) return name;
        int dot = name.lastIndexOf('.');
        String extension = dot > 0 ? name.substring(dot) : "";
        if (extension.length() >= MAX_LENGTH) return prefix(name, MAX_LENGTH);
        String stem = dot > 0 ? name.substring(0, dot) : name;
        return prefix(stem, MAX_LENGTH - extension.length()) + extension;
    }

    static String prefix(String value, int limit) {
        if (limit <= 0) return "";
        if (value.length() <= limit) return value;
        int end = limit;
        if (end > 0 && Character.isHighSurrogate(value.charAt(end - 1))) end--;
        return value.substring(0, end);
    }
}
