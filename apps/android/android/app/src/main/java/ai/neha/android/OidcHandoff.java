package ai.neha.android;

import java.io.UnsupportedEncodingException;
import java.net.URI;
import java.net.URISyntaxException;
import java.net.URLEncoder;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.regex.Pattern;

/**
 * Pure Java 8 protocol rules for Chrome Custom Tabs OIDC sign-in via
 * {@code /api/host/connect/start} and {@code /api/host/connect/<device>/poll}.
 *
 * <p>Intercepts only same-origin {@code /api/host/oauth/<provider>/start}
 * navigations and unauthenticated {@code /space-invite#<token>} entries on
 * deployments with external providers. Leaves {@code /api/mcp/signin/*} and
 * {@code /api/host/oauth/<provider>/link} untouched.
 */
final class OidcHandoff {

    static final int MIN_POLL_INTERVAL_MS = 500;
    static final int DEFAULT_POLL_INTERVAL_MS = 2000;
    static final int DEFAULT_EXPIRES_IN_SECS = 900;
    static final int MIN_EXPIRES_IN_SECS = 10;
    static final int MAX_EXPIRES_IN_SECS = 3600;
    static final String AUTH_DONE_URI = "neha://auth-done";

    private static final Pattern PROVIDER_ID = Pattern.compile("^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$");
    private static final Pattern INVITE_TOKEN = Pattern.compile("^[A-Za-z0-9_-]{16,256}$");
    private static final Pattern DNS_LABEL = Pattern.compile("^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$");
    private static final int MAX_JSON_CHARS = 64 * 1024;
    private static final int MAX_JSON_DEPTH = 32;
    // The route template is the one source of truth for the intercepted path;
    // the fixed pieces around its single `{provider}` segment come from it.
    private static final String OAUTH_START_TEMPLATE = Endpoints.Host.OAUTH_BY_PROVIDER_START;
    private static final String OAUTH_START_PREFIX =
            OAUTH_START_TEMPLATE.substring(0, OAUTH_START_TEMPLATE.indexOf('{'));
    private static final String OAUTH_START_SUFFIX =
            OAUTH_START_TEMPLATE.substring(OAUTH_START_TEMPLATE.indexOf('}') + 1);

    private OidcHandoff() {}

    /** Parsed response from {@code POST /api/host/connect/start}. */
    static final class ConnectStart {
        private final String device;
        private final String code;
        private final int expiresInSecs;
        private final int intervalMs;

        ConnectStart(String device, String code, int expiresInSecs, int intervalMs) {
            this.device = device;
            this.code = code;
            this.expiresInSecs = expiresInSecs;
            this.intervalMs = intervalMs;
        }

        String device() {
            return device;
        }

        String code() {
            return code;
        }

        int expiresInSecs() {
            return expiresInSecs;
        }

        int intervalMs() {
            return intervalMs;
        }
    }

    /**
     * Extracts {@code <provider>} from a same-origin
     * {@code GET <rootOrigin>/api/host/oauth/<provider>/start} URL, or returns
     * {@code null} when the URL must not be intercepted (including
     * {@code /link}, {@code /callback}, {@code /api/mcp/signin/*}, or another
     * origin).
     */
    static String extractOAuthStartProvider(String rootOrigin, String url) {
        if (rootOrigin == null || url == null) return null;
        if (!SpaceAddress.sameOrigin(rootOrigin, url)) return null;
        try {
            SpaceAddress.parse(url);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
        URI uri = parseUri(url.trim());
        if (uri == null || uri.isOpaque()) return null;
        String path = uri.getRawPath();
        if (path == null
                || !path.startsWith(OAUTH_START_PREFIX)
                || !path.endsWith(OAUTH_START_SUFFIX)) {
            return null;
        }
        String middle =
                path.substring(
                        OAUTH_START_PREFIX.length(), path.length() - OAUTH_START_SUFFIX.length());
        if (middle.isEmpty() || middle.indexOf('/') >= 0 || middle.contains("..")) return null;
        return PROVIDER_ID.matcher(middle).matches() ? middle : null;
    }

    /**
     * Extracts the invitation fragment token from a {@code /space-invite#<token>}
     * address, or returns {@code null}.
     */
    static String extractSpaceInviteToken(String url) {
        if (url == null) return null;
        SpaceAddress parsed;
        try {
            parsed = SpaceAddress.parse(url);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
        URI uri = parseUri(parsed.page());
        if (uri == null) return null;
        String path = uri.getRawPath();
        if (path == null) return null;
        while (path.length() > 1 && path.endsWith("/")) {
            path = path.substring(0, path.length() - 1);
        }
        if (!"/space-invite".equals(path)) return null;
        String fragment = uri.getRawFragment();
        if (fragment == null) return null;
        String token = fragment.trim();
        return INVITE_TOKEN.matcher(token).matches() ? token : null;
    }

    /** Formats an 8-character device code as {@code XXXX-XXXX}. */
    static String formatDeviceCode(String raw) {
        if (raw == null) return "";
        StringBuilder clean = new StringBuilder(raw.length());
        for (int i = 0; i < raw.length(); i++) {
            char c = raw.charAt(i);
            if ((c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9')) {
                clean.append(c);
            } else if (c >= 'a' && c <= 'z') {
                clean.append((char) (c - 'a' + 'A'));
            }
        }
        String normalized = clean.toString();
        if (normalized.length() == 8) {
            return normalized.substring(0, 4) + "-" + normalized.substring(4);
        }
        return normalized;
    }

    /** Builds {@code <root>/api/host/oauth/<provider>/start?return_to=%2Fdevice%3Fcode%3D<code>}. */
    static String buildOAuthBrowserUrl(String rootOrigin, String provider, String code) {
        if (rootOrigin == null || provider == null || code == null) return null;
        if (!PROVIDER_ID.matcher(provider).matches()) return null;
        String formatted = formatDeviceCode(code);
        if (formatted.isEmpty()) return null;
        String normalizedOrigin = SpaceAddress.originOf(rootOrigin);
        if (normalizedOrigin == null) return null;
        String returnTo = "/device?code=" + urlEncode(formatted);
        return normalizedOrigin
            + Endpoints.Host.oauthByProviderStart(provider)
            + "?return_to="
            + urlEncode(returnTo);
    }

    /** Builds {@code <root>/device?code=<code>#<token>} for invitation OIDC sign-in. */
    static String buildInviteBrowserUrl(String rootOrigin, String code, String inviteToken) {
        if (rootOrigin == null || code == null || inviteToken == null) return null;
        if (!INVITE_TOKEN.matcher(inviteToken).matches()) return null;
        String formatted = formatDeviceCode(code);
        if (formatted.isEmpty()) return null;
        String normalizedOrigin = SpaceAddress.originOf(rootOrigin);
        if (normalizedOrigin == null) return null;
        return normalizedOrigin + "/device?code=" + urlEncode(formatted) + "#" + inviteToken;
    }

    /** Builds the JSON body for {@code POST /api/host/connect/start}. */
    static String buildStartRequestBody(String spaceInvite) {
        StringBuilder sb = new StringBuilder();
        sb.append("{\"client_kind\":\"android\"");
        if (spaceInvite != null && !spaceInvite.isEmpty()) {
            sb.append(",\"space_invite\":");
            PushPayload.quoteJson(sb, spaceInvite);
        }
        sb.append('}');
        return sb.toString();
    }

    /**
     * Returns whether a {@code GET /api/host/config} JSON response indicates an
     * initialized, unauthenticated deployment with at least one external OIDC
     * provider configured.
     */
    static boolean shouldUseCustomTabsForInvite(String hostConfigJson) {
        if (hostConfigJson == null || hostConfigJson.length() > MAX_JSON_CHARS) return false;
        try {
            Json parser = new Json(hostConfigJson);
            parser.expect('{');
            boolean initialized = true;
            boolean hasAccount = false;
            boolean hasExternalProviders = false;
            parser.whitespace();
            if (!parser.consume('}')) {
                do {
                    String key = parser.string();
                    parser.expect(':');
                    if ("initialized".equals(key)) {
                        Boolean b = parser.nullableBoolean();
                        if (b != null) initialized = b.booleanValue();
                    } else if ("account".equals(key)) {
                        hasAccount = !parser.isNextNull();
                        parser.skipValue(0);
                    } else if ("external_providers".equals(key)) {
                        hasExternalProviders = parser.nonEmptyArray();
                    } else {
                        parser.skipValue(0);
                    }
                } while (parser.consume(','));
                parser.expect('}');
            }
            parser.finish();
            return initialized && !hasAccount && hasExternalProviders;
        } catch (IllegalArgumentException invalid) {
            return false;
        }
    }

    /** Extracts {@code address_mode} from a {@code /api/host/config} JSON response. */
    static String extractAddressModeFromConfig(String hostConfigJson) {
        if (hostConfigJson == null || hostConfigJson.length() > MAX_JSON_CHARS) return null;
        try {
            Json parser = new Json(hostConfigJson);
            parser.expect('{');
            String mode = null;
            parser.whitespace();
            if (!parser.consume('}')) {
                do {
                    String key = parser.string();
                    parser.expect(':');
                    if ("address_mode".equals(key)) {
                        mode = parser.nullableString();
                    } else {
                        parser.skipValue(0);
                    }
                } while (parser.consume(','));
                parser.expect('}');
            }
            parser.finish();
            return mode;
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    /**
     * Resolves the target Space URL from a {@code POST /api/host/space-invitations/lookup}
     * response, mirroring Desktop's {@code remote-login.js}.
     */
    static String resolveInvitationTarget(String rootOrigin, String addressMode, String lookupJson) {
        String normalizedRoot = SpaceAddress.originOf(rootOrigin);
        if (normalizedRoot == null || lookupJson == null || lookupJson.length() > MAX_JSON_CHARS) {
            return null;
        }
        String spaceAddress = null;
        String spaceUrl = null;
        try {
            Json parser = new Json(lookupJson);
            parser.expect('{');
            parser.whitespace();
            if (!parser.consume('}')) {
                do {
                    String key = parser.string();
                    parser.expect(':');
                    if ("space_address".equals(key)) {
                        spaceAddress = parser.nullableString();
                    } else if ("space_url".equals(key)) {
                        spaceUrl = parser.nullableString();
                    } else {
                        parser.skipValue(0);
                    }
                } while (parser.consume(','));
                parser.expect('}');
            }
            parser.finish();
        } catch (IllegalArgumentException invalid) {
            return null;
        }
        if (SpaceBootstrap.MODE_SUBDOMAIN.equals(addressMode) && spaceUrl != null) {
            String candidate = SpaceAddress.originOf(spaceUrl);
            if (
                candidate != null
                    && (SpaceBootstrap.isDirectSubdomainOf(candidate, normalizedRoot)
                        || SpaceBootstrap.isCustomSpaceOrigin(candidate, normalizedRoot))
            ) {
                return candidate + "/";
            }
        }
        if (SpaceBootstrap.MODE_SUBDOMAIN.equals(addressMode) && spaceAddress != null) {
            String label = spaceAddress.toLowerCase(Locale.ROOT);
            if (DNS_LABEL.matcher(label).matches()) {
                URI rootUri = parseUri(normalizedRoot);
                if (rootUri != null && rootUri.getHost() != null) {
                    String host = label + "." + rootUri.getHost().toLowerCase(Locale.ROOT);
                    String authority = rootUri.getPort() == -1 ? host : host + ":" + rootUri.getPort();
                    String candidate = rootUri.getScheme() + "://" + authority + "/";
                    if (SpaceBootstrap.isDirectSubdomainOf(candidate, normalizedRoot)) {
                        return candidate;
                    }
                }
            }
        }
        return normalizedRoot + "/";
    }

    /** Parses the {@code POST /api/host/connect/start} JSON response. */
    static ConnectStart parseConnectStart(String json) {
        if (json == null || json.length() > MAX_JSON_CHARS) return null;
        try {
            Json parser = new Json(json);
            parser.expect('{');
            String device = null;
            String code = null;
            long expiresIn = DEFAULT_EXPIRES_IN_SECS;
            long intervalSecs = DEFAULT_POLL_INTERVAL_MS / 1000;
            parser.whitespace();
            if (!parser.consume('}')) {
                do {
                    String key = parser.string();
                    parser.expect(':');
                    if ("device".equals(key)) {
                        device = parser.nullableString();
                    } else if ("code".equals(key)) {
                        code = parser.nullableString();
                    } else if ("expires_in".equals(key)) {
                        Long val = parser.nullableLong();
                        if (val != null) expiresIn = val.longValue();
                    } else if ("interval".equals(key)) {
                        Long val = parser.nullableLong();
                        if (val != null) intervalSecs = val.longValue();
                    } else {
                        parser.skipValue(0);
                    }
                } while (parser.consume(','));
                parser.expect('}');
            }
            parser.finish();
            if (device == null || device.isEmpty() || code == null || code.isEmpty()) return null;
            // Reject devices with path separators or control characters.
            for (int i = 0; i < device.length(); i++) {
                char c = device.charAt(i);
                if (c <= 0x20 || c == '/' || c == '\\' || c == '?' || c == '#' || c >= 0x7F) {
                    return null;
                }
            }
            int clampedExpires = (int) Math.max(MIN_EXPIRES_IN_SECS, Math.min(MAX_EXPIRES_IN_SECS, expiresIn));
            long rawIntervalMs = intervalSecs <= 0 ? DEFAULT_POLL_INTERVAL_MS : intervalSecs * 1000L;
            int clampedIntervalMs = (int) Math.max(MIN_POLL_INTERVAL_MS, Math.min(30_000L, rawIntervalMs));
            return new ConnectStart(device, code, clampedExpires, clampedIntervalMs);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    /** Parses the {@code status} field from {@code POST /api/host/connect/<device>/poll}. */
    static String parsePollStatus(String json) {
        if (json == null || json.length() > MAX_JSON_CHARS) return null;
        try {
            Json parser = new Json(json);
            parser.expect('{');
            String status = null;
            parser.whitespace();
            if (!parser.consume('}')) {
                do {
                    String key = parser.string();
                    parser.expect(':');
                    if ("status".equals(key)) {
                        status = parser.nullableString();
                    } else {
                        parser.skipValue(0);
                    }
                } while (parser.consume(','));
                parser.expect('}');
            }
            parser.finish();
            if ("pending".equals(status) || "approved".equals(status) || "denied".equals(status)) {
                return status;
            }
            return null;
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    /**
     * Extracts the in-memory {@code __Secure-neha_connect=...} (or loopback
     * {@code neha_connect=...}) cookie pair from response {@code Set-Cookie}
     * headers. Never returns a cleared cookie.
     */
    static String extractConnectCookie(List<String> setCookieHeaders) {
        if (setCookieHeaders == null) return null;
        for (String header : setCookieHeaders) {
            if (header == null) continue;
            int semi = header.indexOf(';');
            String pair = (semi >= 0 ? header.substring(0, semi) : header).trim();
            int eq = pair.indexOf('=');
            if (eq <= 0) continue;
            String name = pair.substring(0, eq).trim();
            String value = pair.substring(eq + 1).trim();
            if (value.isEmpty()) continue;
            if ("__Secure-neha_connect".equals(name) || "neha_connect".equals(name)) {
                return name + "=" + value;
            }
        }
        return null;
    }

    /**
     * Extracts {@code Set-Cookie} headers that set a non-empty Host Session
     * cookie ({@code __Host-neha_host} or {@code neha_host}).
     */
    static List<String> extractHostSetCookies(List<String> setCookieHeaders) {
        if (setCookieHeaders == null || setCookieHeaders.isEmpty()) {
            return Collections.emptyList();
        }
        List<String> out = new ArrayList<>();
        for (String header : setCookieHeaders) {
            if (header == null) continue;
            int semi = header.indexOf(';');
            String pair = (semi >= 0 ? header.substring(0, semi) : header).trim();
            int eq = pair.indexOf('=');
            if (eq <= 0) continue;
            String name = pair.substring(0, eq).trim();
            String value = pair.substring(eq + 1).trim();
            if (value.isEmpty()) continue;
            if (SpaceBootstrap.isHostCookieName(name)) {
                out.add(header.trim());
            }
        }
        return out;
    }

    private static String urlEncode(String value) {
        try {
            return URLEncoder.encode(value, "UTF-8");
        } catch (UnsupportedEncodingException impossible) {
            throw new IllegalStateException(impossible);
        }
    }

    private static URI parseUri(String value) {
        try {
            return new URI(value);
        } catch (URISyntaxException invalid) {
            return null;
        }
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

        boolean isNextNull() {
            whitespace();
            return offset + 4 <= source.length() && source.startsWith("null", offset);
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
            if (isNextNull()) {
                literal("null");
                return null;
            }
            return string();
        }

        Boolean nullableBoolean() {
            whitespace();
            if (isNextNull()) {
                literal("null");
                return null;
            }
            if (offset < source.length() && source.charAt(offset) == 't') {
                literal("true");
                return Boolean.TRUE;
            }
            if (offset < source.length() && source.charAt(offset) == 'f') {
                literal("false");
                return Boolean.FALSE;
            }
            throw invalid();
        }

        Long nullableLong() {
            whitespace();
            if (isNextNull()) {
                literal("null");
                return null;
            }
            int start = offset;
            number();
            String raw = source.substring(start, offset);
            try {
                return Long.valueOf(raw);
            } catch (NumberFormatException ex) {
                throw invalid();
            }
        }

        boolean nonEmptyArray() {
            whitespace();
            if (isNextNull()) {
                literal("null");
                return false;
            }
            expect('[');
            whitespace();
            if (consume(']')) return false;
            do {
                skipValue(1);
            } while (consume(','));
            expect(']');
            return true;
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
            return new IllegalArgumentException("Invalid OIDC handoff JSON.");
        }
    }
}
