package ai.neha.android;

import java.io.UnsupportedEncodingException;
import java.net.URI;
import java.net.URISyntaxException;
import java.net.URLDecoder;
import java.util.Locale;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * Pure Java 8 parser and validator for {@code neha://} deep links and
 * {@code ACTION_SEND} shared text.
 *
 * <p>All addresses are validated through {@link SpaceAddress#parse} and
 * {@link SpaceBootstrap#isHandoffPath}. {@code neha://ui/...}, {@code /__auth},
 * credentials, non-HTTPS remote URLs, dangerous schemes, and oversized inputs
 * are strictly rejected.
 *
 * <p>A direct connect code arrives as {@link Kind#DIRECT}: the whole shared
 * text is a {@code neha-connect/1:} code, or an otherwise valid Space link
 * carries one in its {@code #p2p=} fragment. The link part of such a mixed
 * link still has to be a Space address, and a link whose fragment names
 * {@code p2p=} without a usable code is refused rather than opened as a page.
 */
final class DeepLink {

    static final int MAX_URI_LENGTH = 2048;
    static final int MAX_SHARED_TEXT_LENGTH = 8192;

    private static final Pattern JOIN_CODE = Pattern.compile("^[A-Za-z0-9_-]{43}$");
    private static final Pattern SHARED_HTTPS_URL = Pattern.compile("(?i)https://[^\\s<>\"'\\u3000-\\u303F\\uFF00-\\uFFEF]+");
    private static final String TRAILING_PUNCTUATION = ".,;:!?)\\]}>'\"";

    enum Kind {
        JOIN,
        OPEN,
        AUTH_DONE,
        /** A direct connect code, optionally inside a mixed web link. */
        DIRECT
    }

    private final Kind kind;
    private final String origin;
    private final String url;
    private final String code;

    private DeepLink(Kind kind, String origin, String url, String code) {
        this.kind = kind;
        this.origin = origin;
        this.url = url;
        this.code = code;
    }

    Kind kind() {
        return kind;
    }

    /**
     * Normalized target origin (for JOIN and OPEN), or the web origin a mixed
     * link also names (for DIRECT); null for a bare connect code.
     */
    String origin() {
        return origin;
    }

    /** Full validated target URL (for OPEN); the web page of a mixed DIRECT link. */
    String url() {
        return url;
    }

    /**
     * One-time 43-char base64url desktop-redeem handoff code (for
     * {@link Kind#JOIN}), or the {@code neha-connect/1:} code (for
     * {@link Kind#DIRECT}).
     */
    String code() {
        return code;
    }

    /**
     * Parses a {@code neha://} URI, or returns {@code null} when rejected.
     */
    static DeepLink parseUri(String rawUri) {
        if (rawUri == null) return null;
        String value = rawUri.trim();
        if (value.isEmpty() || value.length() > MAX_URI_LENGTH) return null;
        URI uri;
        try {
            uri = new URI(value);
        } catch (URISyntaxException invalid) {
            return null;
        }
        if (uri.isOpaque()) return null;
        String scheme = uri.getScheme();
        if (scheme == null || !"neha".equalsIgnoreCase(scheme)) return null;
        if (uri.getRawUserInfo() != null || uri.getPort() != -1) return null;
        String host = uri.getHost();
        if (host == null || host.isEmpty()) return null;
        host = host.toLowerCase(Locale.ROOT);

        // Explicitly reject internal shell paths.
        if ("ui".equals(host)) return null;

        String path = uri.getRawPath();
        if (path != null && !path.isEmpty() && !"/".equals(path)) return null;
        if (uri.getRawFragment() != null) return null;

        if ("auth-done".equals(host)) {
            if (uri.getRawQuery() != null && !uri.getRawQuery().isEmpty()) return null;
            return new DeepLink(Kind.AUTH_DONE, null, null, null);
        }

        if ("join".equals(host)) {
            return parseJoin(uri.getRawQuery());
        }

        if ("open".equals(host)) {
            return parseOpen(uri.getRawQuery());
        }

        return null;
    }

    /**
     * Extracts and validates the first {@code https://} URL from shared plain
     * text ({@code ACTION_SEND}), or the direct connect code the whole text
     * is. Returns {@code null} when none is valid.
     */
    static DeepLink parseSharedText(String text) {
        if (text == null || text.isEmpty()) return null;
        String bounded = text.length() > MAX_SHARED_TEXT_LENGTH
            ? text.substring(0, MAX_SHARED_TEXT_LENGTH)
            : text;
        String code = ConnectCode.extract(bounded.trim());
        if (code != null && bounded.trim().startsWith(ConnectCode.PREFIX)) {
            return new DeepLink(Kind.DIRECT, null, null, code);
        }
        Matcher matcher = SHARED_HTTPS_URL.matcher(bounded);
        if (!matcher.find()) return null;
        String candidate = trimTrailingPunctuation(matcher.group());
        if (candidate.isEmpty() || candidate.length() > MAX_URI_LENGTH) return null;
        return openFromValidatedUrl(candidate);
    }

    /** Builds the JSON body for {@code POST /api/host/space-invitations/desktop-redeem}. */
    static String buildRedeemRequestBody(String code) {
        StringBuilder sb = new StringBuilder();
        sb.append("{\"code\":");
        PushPayload.quoteJson(sb, code);
        sb.append('}');
        return sb.toString();
    }

    /**
     * Parses and validates the {@code {"url":"..."}} response from
     * {@code POST /api/host/space-invitations/desktop-redeem} against
     * {@code expectedOrigin}.
     *
     * <p>The redeemed Space URL must stay on {@code expectedOrigin} or a direct
     * single-label subdomain beneath it so a compromised or misconfigured
     * deployment cannot redirect the shell to an unrelated host or loopback.
     */
    static String parseRedeemResponseUrl(String expectedOrigin, String json) {
        if (expectedOrigin == null || json == null || json.length() > 16 * 1024) return null;
        String normalizedExpected;
        try {
            normalizedExpected = SpaceAddress.parse(expectedOrigin).origin();
        } catch (IllegalArgumentException invalid) {
            return null;
        }
        String rawUrl = extractTopLevelStringField(json, "url");
        if (rawUrl == null || rawUrl.isEmpty()) return null;
        DeepLink validated = openFromValidatedUrl(rawUrl);
        if (validated == null) return null;
        boolean allowed = SpaceAddress.sameOrigin(normalizedExpected, validated.url())
            || SpaceBootstrap.isDirectSubdomainOf(validated.url(), normalizedExpected);
        return allowed ? validated.url() : null;
    }

    /**
     * Parses a candidate custom-domain Space URL from a desktop-redeem answer;
     * callers must mutually attest it with {@code expectedOrigin} over HTTPS
     * before accepting it.
     */
    static String parseCustomRedeemResponseUrl(String expectedOrigin, String json) {
        if (expectedOrigin == null || json == null || json.length() > 16 * 1024) return null;
        String normalizedExpected;
        try {
            normalizedExpected = SpaceAddress.parse(expectedOrigin).origin();
        } catch (IllegalArgumentException invalid) {
            return null;
        }
        String rawUrl = extractTopLevelStringField(json, "url");
        if (rawUrl == null || rawUrl.isEmpty()) return null;
        DeepLink validated = openFromValidatedUrl(rawUrl);
        if (validated == null) return null;
        return SpaceBootstrap.isCustomSpaceOrigin(validated.url(), normalizedExpected)
            ? validated.url()
            : null;
    }

    private static DeepLink parseJoin(String rawQuery) {
        if (rawQuery == null || rawQuery.isEmpty()) return null;
        String code = null;
        String originRaw = null;
        int codeCount = 0;
        int originCount = 0;
        for (String part : rawQuery.split("&", -1)) {
            if (part.isEmpty()) return null;
            int eq = part.indexOf('=');
            if (eq < 0) return null;
            String key = decodeQuery(part.substring(0, eq));
            String value = decodeQuery(part.substring(eq + 1));
            if (key == null || value == null) return null;
            if ("code".equals(key)) {
                codeCount++;
                code = value;
            } else if ("origin".equals(key)) {
                originCount++;
                originRaw = value;
            } else {
                return null;
            }
        }
        if (codeCount != 1 || originCount != 1) return null;
        if (code == null || !JOIN_CODE.matcher(code).matches()) return null;
        if (originRaw == null || originRaw.isEmpty()) return null;

        SpaceAddress parsed;
        try {
            parsed = SpaceAddress.parse(originRaw);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
        // Require originRaw to be a pure origin (no path beyond /, no query, no fragment).
        if (!parsed.page().equals(parsed.origin() + "/")) return null;
        String strippedOrigin = stripTrailingSlashes(originRaw.trim());
        if (!parsed.origin().equalsIgnoreCase(strippedOrigin)) return null;
        return new DeepLink(Kind.JOIN, parsed.origin(), null, code);
    }

    private static DeepLink parseOpen(String rawQuery) {
        if (rawQuery == null || rawQuery.isEmpty()) return null;
        String targetUrl = null;
        int urlCount = 0;
        for (String part : rawQuery.split("&", -1)) {
            if (part.isEmpty()) return null;
            int eq = part.indexOf('=');
            if (eq < 0) return null;
            String key = decodeQuery(part.substring(0, eq));
            String value = decodeQuery(part.substring(eq + 1));
            if (key == null || value == null) return null;
            if ("url".equals(key)) {
                urlCount++;
                targetUrl = value;
            } else {
                return null;
            }
        }
        if (urlCount != 1 || targetUrl == null || targetUrl.isEmpty()) return null;
        return openFromValidatedUrl(targetUrl);
    }

    private static DeepLink openFromValidatedUrl(String rawUrl) {
        if (rawUrl == null || rawUrl.length() > MAX_URI_LENGTH) return null;
        SpaceAddress parsed;
        try {
            parsed = SpaceAddress.parse(rawUrl);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
        if (SpaceBootstrap.isHandoffPath(parsed.page())) return null;
        String code = ConnectCode.extract(parsed.page());
        if (code != null) return new DeepLink(Kind.DIRECT, parsed.origin(), parsed.page(), code);
        // A link that claims a direct code but carries none must not fall
        // back to its web page: the user aimed at the direct connection.
        if (ConnectCode.isMixedLink(rawUrl)) return null;
        return new DeepLink(Kind.OPEN, parsed.origin(), parsed.page(), null);
    }

    private static String trimTrailingPunctuation(String value) {
        int end = value.length();
        while (end > 0 && TRAILING_PUNCTUATION.indexOf(value.charAt(end - 1)) >= 0) {
            end--;
        }
        return value.substring(0, end);
    }

    private static String stripTrailingSlashes(String value) {
        int end = value.length();
        while (end > 0 && value.charAt(end - 1) == '/') end--;
        return value.substring(0, end);
    }

    private static String decodeQuery(String raw) {
        try {
            return URLDecoder.decode(raw, "UTF-8");
        } catch (IllegalArgumentException | UnsupportedEncodingException invalid) {
            return null;
        }
    }

    private static String extractTopLevelStringField(String json, String fieldName) {
        try {
            MiniJson parser = new MiniJson(json);
            parser.expect('{');
            String result = null;
            parser.whitespace();
            if (!parser.consume('}')) {
                do {
                    String key = parser.string();
                    parser.expect(':');
                    if (fieldName.equals(key)) {
                        result = parser.nullableString();
                    } else {
                        parser.skipValue(0);
                    }
                } while (parser.consume(','));
                parser.expect('}');
            }
            parser.finish();
            return result;
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    private static final class MiniJson {
        private final String source;
        private int offset;

        MiniJson(String source) {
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
                            char h = hex.charAt(i);
                            boolean ok = (h >= '0' && h <= '9')
                                || (h >= 'a' && h <= 'f')
                                || (h >= 'A' && h <= 'F');
                            if (!ok) throw invalid();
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
            if (offset + 4 <= source.length() && source.startsWith("null", offset)) {
                offset += 4;
                return null;
            }
            return string();
        }

        void skipValue(int depth) {
            if (depth > 16) throw invalid();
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
            } else if (source.startsWith("true", offset)) {
                offset += 4;
            } else if (source.startsWith("false", offset)) {
                offset += 5;
            } else if (source.startsWith("null", offset)) {
                offset += 4;
            } else if (c == '-' || (c >= '0' && c <= '9')) {
                if (c == '-') offset++;
                if (offset >= source.length()) throw invalid();
                char first = source.charAt(offset);
                if (first == '0') {
                    offset++;
                } else if (first >= '1' && first <= '9') {
                    while (offset < source.length() && source.charAt(offset) >= '0' && source.charAt(offset) <= '9') {
                        offset++;
                    }
                } else {
                    throw invalid();
                }
                if (offset < source.length() && source.charAt(offset) == '.') {
                    offset++;
                    if (offset >= source.length() || source.charAt(offset) < '0' || source.charAt(offset) > '9') {
                        throw invalid();
                    }
                    while (offset < source.length() && source.charAt(offset) >= '0' && source.charAt(offset) <= '9') {
                        offset++;
                    }
                }
                if (offset < source.length() && (source.charAt(offset) == 'e' || source.charAt(offset) == 'E')) {
                    offset++;
                    if (offset < source.length() && (source.charAt(offset) == '+' || source.charAt(offset) == '-')) {
                        offset++;
                    }
                    if (offset >= source.length() || source.charAt(offset) < '0' || source.charAt(offset) > '9') {
                        throw invalid();
                    }
                    while (offset < source.length() && source.charAt(offset) >= '0' && source.charAt(offset) <= '9') {
                        offset++;
                    }
                }
            } else {
                throw invalid();
            }
        }

        void finish() {
            whitespace();
            if (offset != source.length()) throw invalid();
        }

        private static IllegalArgumentException invalid() {
            return new IllegalArgumentException("Invalid JSON.");
        }
    }
}
