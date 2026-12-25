package ai.neha.android;

import java.net.URI;
import java.net.URISyntaxException;
import java.util.Locale;

/**
 * Pure Java 8 Web Push payload parser, localized body-free notification text
 * formatter, and endpoint/URL validator for UnifiedPush.
 *
 * <p>Mirrors {@code ui/public/sw.js}'s notification copy contract and strictly
 * validates relative target paths so a push payload can never open an external
 * origin.
 */
final class PushPayload {

    static final int MAX_PAYLOAD_CHARS = 16 * 1024;
    static final int MAX_URL_LENGTH = 2048;
    private static final int MAX_JSON_DEPTH = 16;

    private final String kind;
    private final String title;
    private final String url;
    private final String tag;
    private final String actor;

    private PushPayload(String kind, String title, String url, String tag, String actor) {
        this.kind = kind;
        this.title = title;
        this.url = url;
        this.tag = tag;
        this.actor = actor;
    }

    String kind() {
        return kind;
    }

    String title() {
        return title;
    }

    /** Validated relative path starting with {@code /} and never {@code //}. */
    String url() {
        return url;
    }

    String tag() {
        return tag;
    }

    String actor() {
        return actor;
    }

    /**
     * Parses a decrypted JSON push payload into a validated {@link PushPayload}.
     *
     * <p>An absent or invalid {@code url} (such as an absolute external URL or
     * protocol-relative {@code //evil.com}) is rejected and replaced with
     * {@code "/"}. Malformed JSON returns {@code null}.
     */
    static PushPayload parse(String json) {
        if (json == null || json.length() > MAX_PAYLOAD_CHARS) return null;
        try {
            Json parser = new Json(json);
            parser.expect('{');
            String kind = "";
            String title = "";
            String rawUrl = null;
            String tag = null;
            String actor = null;
            parser.whitespace();
            if (!parser.consume('}')) {
                do {
                    String key = parser.string();
                    parser.expect(':');
                    if ("kind".equals(key)) {
                        String val = parser.nullableString();
                        if (val != null) kind = val;
                    } else if ("title".equals(key)) {
                        String val = parser.nullableString();
                        if (val != null) title = val;
                    } else if ("url".equals(key)) {
                        rawUrl = parser.nullableString();
                    } else if ("tag".equals(key)) {
                        tag = parser.nullableString();
                    } else if ("actor".equals(key)) {
                        actor = parser.nullableString();
                    } else {
                        parser.skipValue(0);
                    }
                } while (parser.consume(','));
                parser.expect('}');
            }
            parser.finish();
            String safeUrl = parseRelativeUrl(rawUrl);
            if (safeUrl == null) safeUrl = "/";
            String cleanTag = tag != null && !tag.isEmpty() ? tag : null;
            String cleanActor = actor != null && !actor.trim().isEmpty() ? actor.trim() : null;
            return new PushPayload(kind, title, safeUrl, cleanTag, cleanActor);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    /**
     * Validates a push notification's relative URL.
     *
     * <p>Accepts only paths beginning with a single {@code /} (never
     * {@code //}, never a scheme, never backslashes, never control characters,
     * and never {@code /__auth}). Returns {@code null} when refused.
     */
    static String parseRelativeUrl(String raw) {
        if (raw == null) return null;
        if (raw.isEmpty() || raw.length() > MAX_URL_LENGTH) return null;
        if (raw.charAt(0) != '/') return null;
        if (raw.length() >= 2 && raw.charAt(1) == '/') return null;
        for (int i = 0; i < raw.length(); i++) {
            char c = raw.charAt(i);
            if (c < 0x20 || c == 0x7F || c == '\\') return null;
        }
        if ("/__auth".equals(raw) || raw.startsWith("/__auth?") || raw.startsWith("/__auth/") || raw.startsWith("/__auth#")) {
            return null;
        }
        return raw;
    }

    /**
     * Combines a stored Space origin with a validated relative notification path.
     * Returns {@code null} if either argument is invalid.
     */
    static String resolveTargetUrl(String spaceOrigin, String relativeUrl) {
        if (spaceOrigin == null) return null;
        String safePath = parseRelativeUrl(relativeUrl);
        if (safePath == null) return null;
        SpaceAddress parsedOrigin;
        try {
            parsedOrigin = SpaceAddress.parse(spaceOrigin);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
        String candidate = parsedOrigin.origin() + safePath;
        SpaceAddress parsedTarget;
        try {
            parsedTarget = SpaceAddress.parse(candidate);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
        if (!parsedOrigin.origin().equals(parsedTarget.origin())) return null;
        if (SpaceBootstrap.isHandoffPath(parsedTarget.page())) return null;
        return parsedTarget.page();
    }

    /** Resolves this payload's target URL on {@code spaceOrigin}. */
    String targetUrl(String spaceOrigin) {
        return resolveTargetUrl(spaceOrigin, url);
    }

    /** Localized notification title, matching {@code ui/public/sw.js}. */
    String notificationTitle(boolean chinese) {
        if ("automation_stopped".equals(kind)) {
            return chinese ? "自动化已停止" : "Automation stopped";
        }
        if ("computer_update".equals(kind)) {
            return chinese ? "电脑更新" : "Computer update";
        }
        return title != null && !title.isEmpty() ? title : "Neha";
    }

    /** Localized body-free notification text, matching {@code ui/public/sw.js}. */
    String notificationBody(boolean chinese) {
        if ("finished".equals(kind)) {
            return chinese ? "完成了一次运行。" : "Finished a run.";
        }
        if ("failed".equals(kind)) {
            return chinese ? "运行失败。" : "A run failed.";
        }
        if ("approval".equals(kind)) {
            return chinese ? "等待你的审批。" : "Needs your approval.";
        }
        if ("credential".equals(kind)) {
            return chinese ? "等待你提供凭证。" : "Waits for a credential.";
        }
        if ("question".equals(kind)) {
            return chinese ? "有一个问题要问你。" : "Has a question for you.";
        }
        if ("control_request".equals(kind) || "takeover".equals(kind)) {
            return chinese ? "等待你控制屏幕。" : "Waiting for you to take control.";
        }
        if ("automation_stopped".equals(kind)) {
            return chinese ? "你创建的自动化已停止。" : "An Automation you created stopped.";
        }
        if ("computer_update".equals(kind)) {
            if (actor == null) {
                return chinese ? "有一台电脑需要更新。" : "A Computer needs an update.";
            }
            return chinese ? actor + " 需要更新 Neha。" : actor + " needs a Neha update.";
        }
        if ("message".equals(kind)) {
            String group = title != null && !title.isEmpty() ? title : "Neha";
            if (actor == null) return group;
            return chinese ? actor + " 在 " + group + " 提到了你" : actor + " mentioned you in " + group;
        }
        return "";
    }

    /**
     * Validates a UnifiedPush endpoint before sending it to the Space.
     *
     * <p>Requires a public {@code https://} URL of at most 2048 characters with
     * no credentials and no loopback/private/link-local literal address.
     */
    static boolean isValidPushEndpoint(String endpoint) {
        if (endpoint == null) return false;
        String trimmed = endpoint.trim();
        if (trimmed.isEmpty() || trimmed.length() > MAX_URL_LENGTH) return false;
        if (!trimmed.equals(endpoint)) return false;
        URI uri;
        try {
            uri = new URI(trimmed);
        } catch (URISyntaxException invalid) {
            return false;
        }
        if (uri.isOpaque()) return false;
        String scheme = uri.getScheme();
        if (scheme == null || !"https".equalsIgnoreCase(scheme)) return false;
        if (uri.getRawUserInfo() != null) return false;
        String host = uri.getHost();
        if (host == null || host.isEmpty()) return false;
        String lowerHost = host.toLowerCase(Locale.ROOT);
        if (SpaceAddress.isLoopback(lowerHost)) return false;
        if (isPrivateOrReservedIpLiteral(lowerHost)) return false;
        int port = uri.getPort();
        return port >= -1 && port <= 65535;
    }

    /** Extracts and validates the VAPID public key from {@code GET /api/push}. */
    static String parseVapidKey(String json) {
        if (json == null || json.length() > MAX_PAYLOAD_CHARS) return null;
        try {
            Json parser = new Json(json);
            parser.expect('{');
            String vapidKey = null;
            parser.whitespace();
            if (!parser.consume('}')) {
                do {
                    String key = parser.string();
                    parser.expect(':');
                    if ("key".equals(key)) {
                        vapidKey = parser.nullableString();
                    } else {
                        parser.skipValue(0);
                    }
                } while (parser.consume(','));
                parser.expect('}');
            }
            parser.finish();
            if (vapidKey == null || vapidKey.isEmpty()) return null;
            byte[] decoded = WebPushCrypto.decodeBase64Url(vapidKey);
            if (decoded.length != WebPushCrypto.P256_PUBLIC_KEY_BYTES || decoded[0] != 0x04) {
                return null;
            }
            return vapidKey;
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    /** Builds the JSON body for {@code POST /api/push/subscriptions}. */
    static String buildSubscribeBody(String endpoint, String p256dh, String auth) {
        StringBuilder sb = new StringBuilder();
        sb.append("{\"endpoint\":");
        quoteJson(sb, endpoint);
        sb.append(",\"keys\":{\"p256dh\":");
        quoteJson(sb, p256dh);
        sb.append(",\"auth\":");
        quoteJson(sb, auth);
        sb.append("}}");
        return sb.toString();
    }

    /** Builds the JSON body for {@code DELETE /api/push/subscriptions}. */
    static String buildUnsubscribeBody(String endpoint) {
        StringBuilder sb = new StringBuilder();
        sb.append("{\"endpoint\":");
        quoteJson(sb, endpoint);
        sb.append('}');
        return sb.toString();
    }

    /** Deterministic notification ID collapsed by Space origin and tag. */
    static int notificationId(String spaceOrigin, String tag) {
        String key = (spaceOrigin == null ? "" : spaceOrigin)
            + "\0"
            + (tag == null || tag.isEmpty() ? "default" : tag);
        int hash = key.hashCode();
        // Keep away from 0 and updater IDs (positive low integers).
        return 0x40000000 | (hash & 0x3FFFFFFF);
    }

    private static boolean isPrivateOrReservedIpLiteral(String host) {
        if (host.startsWith("[") && host.endsWith("]")) {
            String v6 = host.substring(1, host.length() - 1);
            if (v6.equals("::") || v6.equals("::1")) return true;
            if (v6.startsWith("fe80:") || v6.startsWith("fc") || v6.startsWith("fd")) return true;
            if (v6.startsWith("::ffff:")) {
                return isPrivateIpv4Literal(v6.substring(7));
            }
            return false;
        }
        return isPrivateIpv4Literal(host);
    }

    private static boolean isPrivateIpv4Literal(String host) {
        String[] parts = host.split("\\.", -1);
        if (parts.length != 4) return false;
        int[] octets = new int[4];
        for (int i = 0; i < 4; i++) {
            if (parts[i].isEmpty() || parts[i].length() > 3) return false;
            for (int j = 0; j < parts[i].length(); j++) {
                char c = parts[i].charAt(j);
                if (c < '0' || c > '9') return false;
            }
            int value = Integer.parseInt(parts[i]);
            if (value < 0 || value > 255) return false;
            octets[i] = value;
        }
        int a = octets[0];
        int b = octets[1];
        return a == 0
            || a == 10
            || a == 127
            || (a == 100 && b >= 64 && b <= 127)
            || (a == 169 && b == 254)
            || (a == 172 && b >= 16 && b <= 31)
            || (a == 192 && b == 168)
            || a >= 224;
    }

    static void quoteJson(StringBuilder output, String value) {
        output.append('"');
        if (value != null) {
            for (int i = 0; i < value.length(); i++) {
                char c = value.charAt(i);
                switch (c) {
                    case '"':
                        output.append("\\\"");
                        break;
                    case '\\':
                        output.append("\\\\");
                        break;
                    case '\b':
                        output.append("\\b");
                        break;
                    case '\f':
                        output.append("\\f");
                        break;
                    case '\n':
                        output.append("\\n");
                        break;
                    case '\r':
                        output.append("\\r");
                        break;
                    case '\t':
                        output.append("\\t");
                        break;
                    default:
                        if (c < 0x20) {
                            output.append("\\u");
                            String hex = Integer.toHexString(c);
                            for (int pad = hex.length(); pad < 4; pad++) output.append('0');
                            output.append(hex);
                        } else {
                            output.append(c);
                        }
                        break;
                }
            }
        }
        output.append('"');
    }

    private static final class Json {
        private final String source;
        private int offset;

        Json(String source) {
            this.source = source;
        }

        void expect(char expected) {
            whitespace();
            if (offset >= source.length() || source.charAt(offset) != expected) throw invalid();
            offset++;
        }

        boolean consume(char expected) {
            whitespace();
            if (offset < source.length() && source.charAt(offset) == expected) {
                offset++;
                return true;
            }
            return false;
        }

        void whitespace() {
            while (offset < source.length()) {
                char c = source.charAt(offset);
                if (c != ' ' && c != '\n' && c != '\r' && c != '\t') break;
                offset++;
            }
        }

        String string() {
            expect('"');
            StringBuilder value = new StringBuilder();
            while (offset < source.length()) {
                char c = source.charAt(offset++);
                if (c == '"') return value.toString();
                if (c < 0x20) throw invalid();
                if (c != '\\') {
                    value.append(c);
                    continue;
                }
                if (offset >= source.length()) throw invalid();
                char escaped = source.charAt(offset++);
                switch (escaped) {
                    case '"':
                        value.append('"');
                        break;
                    case '\\':
                        value.append('\\');
                        break;
                    case '/':
                        value.append('/');
                        break;
                    case 'b':
                        value.append('\b');
                        break;
                    case 'f':
                        value.append('\f');
                        break;
                    case 'n':
                        value.append('\n');
                        break;
                    case 'r':
                        value.append('\r');
                        break;
                    case 't':
                        value.append('\t');
                        break;
                    case 'u':
                        if (offset + 4 > source.length()) throw invalid();
                        String hex = source.substring(offset, offset + 4);
                        for (int i = 0; i < 4; i++) {
                            if (!isHex(hex.charAt(i))) throw invalid();
                        }
                        value.append((char) Integer.parseInt(hex, 16));
                        offset += 4;
                        break;
                    default:
                        throw invalid();
                }
            }
            throw invalid();
        }

        String nullableString() {
            whitespace();
            if (offset < source.length() && source.charAt(offset) == 'n') {
                literal("null");
                return null;
            }
            return string();
        }

        void skipValue(int depth) {
            if (depth > MAX_JSON_DEPTH) throw invalid();
            whitespace();
            if (offset >= source.length()) throw invalid();
            char c = source.charAt(offset);
            if (c == '"') {
                string();
            } else if (c == '{') {
                offset++;
                whitespace();
                if (!consume('}')) {
                    do {
                        string();
                        expect(':');
                        skipValue(depth + 1);
                    } while (consume(','));
                    expect('}');
                }
            } else if (c == '[') {
                offset++;
                whitespace();
                if (!consume(']')) {
                    do {
                        skipValue(depth + 1);
                    } while (consume(','));
                    expect(']');
                }
            } else if (c == 't') {
                literal("true");
            } else if (c == 'f') {
                literal("false");
            } else if (c == 'n') {
                literal("null");
            } else if (c == '-' || isDigit(c)) {
                number();
            } else {
                throw invalid();
            }
        }

        void finish() {
            whitespace();
            if (offset != source.length()) throw invalid();
        }

        private void literal(String expected) {
            whitespace();
            if (offset + expected.length() > source.length() || !source.startsWith(expected, offset)) {
                throw invalid();
            }
            offset += expected.length();
        }

        private void number() {
            whitespace();
            if (offset < source.length() && source.charAt(offset) == '-') offset++;
            if (offset >= source.length()) throw invalid();
            char first = source.charAt(offset);
            if (first == '0') {
                offset++;
            } else if (first >= '1' && first <= '9') {
                do {
                    offset++;
                } while (offset < source.length() && isDigit(source.charAt(offset)));
            } else {
                throw invalid();
            }
            if (offset < source.length() && source.charAt(offset) == '.') {
                offset++;
                if (offset >= source.length() || !isDigit(source.charAt(offset))) throw invalid();
                while (offset < source.length() && isDigit(source.charAt(offset))) offset++;
            }
            if (offset < source.length() && (source.charAt(offset) == 'e' || source.charAt(offset) == 'E')) {
                offset++;
                if (offset < source.length() && (source.charAt(offset) == '+' || source.charAt(offset) == '-')) {
                    offset++;
                }
                if (offset >= source.length() || !isDigit(source.charAt(offset))) throw invalid();
                while (offset < source.length() && isDigit(source.charAt(offset))) offset++;
            }
        }

        private static boolean isDigit(char c) {
            return c >= '0' && c <= '9';
        }

        private static boolean isHex(char c) {
            return isDigit(c) || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
        }

        private static IllegalArgumentException invalid() {
            return new IllegalArgumentException("Invalid push JSON.");
        }
    }
}
