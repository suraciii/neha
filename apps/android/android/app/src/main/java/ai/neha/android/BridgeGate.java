package ai.neha.android;

import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * The gate in front of one running local bridge.
 *
 * <p>The native library listens on {@code 127.0.0.1:<port>} and answers only
 * to the exact host {@code neha-peer-<slug16>.localhost:<port>} with the
 * in-memory {@code _neha_bridge_gate} cookie. The shell is the only party
 * that learns that cookie, and it hands it to Android's cookie jar for that
 * one origin and nothing else: never the peer origin, never a web page, and
 * never the Capacitor bridge. {@code HttpOnly} keeps it away from page script
 * and {@code SameSite=Strict} keeps every request carrying it same-site.
 *
 * <p>This class is plain Java so the policy is unit-tested with a fake jar.
 */
final class BridgeGate {

    static final String GATE_COOKIE = "_neha_bridge_gate";
    static final String HOST_PREFIX = "neha-peer-";
    static final String LOOPBACK_SUFFIX = ".localhost";
    /** 400 days, the lifetime the Space gives its own Host Session cookie. */
    static final long SESSION_MAX_AGE_SECONDS = 400L * 24 * 60 * 60;

    private static final Pattern SLUG = Pattern.compile("[a-z2-7]{16}");
    private static final Pattern BRIDGE_ORIGIN =
        Pattern.compile("^http://neha-peer-([a-z2-7]{16})\\.localhost:([0-9]{1,5})$");
    private static final Pattern GATE_HEADER = Pattern.compile("^_neha_bridge_gate=([A-Za-z0-9_-]{43})$");
    private static final Pattern GATE_SET_COOKIE =
        Pattern.compile("^_neha_bridge_gate=([A-Za-z0-9_-]{43}); Path=/; HttpOnly; SameSite=Strict$");
    private static final Pattern SESSION_COOKIE = Pattern.compile("^([A-Za-z0-9_-]{1,128})=([A-Za-z0-9_-]{1,8192})$");
    private static final Pattern PEER_ORIGIN =
        Pattern.compile("^https://([a-z2-7]{16})\\.p2p\\.neha\\.invalid$");

    private BridgeGate() {}

    /** The cookie jar the shell writes bridge capabilities into. */
    interface CookieJar {
        /** Sets one Set-Cookie style header for {@code url}; whether it was accepted. */
        boolean setCookie(String url, String header);
    }

    /** Whether {@code url} is exactly one bridge origin: no path, query, or fragment. */
    static boolean isBridgeOrigin(String url) {
        return slugOf(url) != null;
    }

    /** The Space label a bridge origin names, or null for any other URL. */
    static String slugOf(String bridgeUrl) {
        if (bridgeUrl == null) return null;
        Matcher matcher = BRIDGE_ORIGIN.matcher(bridgeUrl);
        if (!matcher.matches()) return null;
        int port = Integer.parseInt(matcher.group(2));
        return port >= 1 && port <= 65535 ? matcher.group(1) : null;
    }

    /** The canonical peer origin behind a bridge origin, or null. */
    static String peerOriginOf(String bridgeUrl) {
        String slug = slugOf(bridgeUrl);
        return slug == null ? null : "https://" + slug + DirectTarget.PEER_SUFFIX;
    }

    /** The exact {@code Host} header value the bridge demands, or null. */
    static String hostOf(String bridgeUrl) {
        String slug = slugOf(bridgeUrl);
        if (slug == null) return null;
        return bridgeUrl.substring("http://".length());
    }

    /** The bridge's loopback port, or -1. */
    static int portOf(String bridgeUrl) {
        String slug = slugOf(bridgeUrl);
        if (slug == null) return -1;
        return Integer.parseInt(bridgeUrl.substring(bridgeUrl.lastIndexOf(':') + 1));
    }

    /** The Set-Cookie header that carries the gate to its bridge origin. */
    static String gateSetCookieHeader(BridgeInfo bridge) {
        String secret = gateSecret(bridge.gateCookieHeader());
        return secret == null
            ? null
            : GATE_COOKIE + "=" + secret + "; Path=/; HttpOnly; SameSite=Strict";
    }

    /** The Set-Cookie header that carries the paired session, or null. */
    static String sessionSetCookieHeader(DirectRecord record) {
        String header = record == null ? null : record.sessionCookieHeader();
        if (header == null) return null;
        String name = header.substring(0, header.indexOf('='));
        String secure = requiresSecure(name) ? "; Secure" : "";
        return header + "; Path=/; HttpOnly; SameSite=Strict" + secure
            + "; Max-Age=" + SESSION_MAX_AGE_SECONDS;
    }

    /**
     * Chromium rejects a {@code __Host-} or {@code __Secure-} cookie unless
     * the Set-Cookie header carries {@code Secure} (and __Host also requires
     * Path=/ with no Domain). The local bridge is a trustworthy loopback
     * origin, so a Secure cookie is accepted and sent there; the bridge then
     * forwards the original cookie name to the HTTPS peer origin.
     */
    private static boolean requiresSecure(String cookieName) {
        return cookieName.startsWith("__Host-") || cookieName.startsWith("__Secure-");
    }

    /**
     * Installs the gate and the paired session on the exact bridge origin.
     *
     * <p>Nothing is written unless the bridge and the record name the same
     * Space and both cookies have their exact shape, so a partial or
     * mismatched descriptor never leaves half a capability in the jar.
     */
    static boolean install(BridgeInfo bridge, DirectRecord record, CookieJar jar) {
        if (bridge == null || record == null || jar == null) return false;
        String gate = gateSetCookieHeader(bridge);
        if (gate == null) return false;
        String session = sessionSetCookieHeader(record);
        if (session == null && (record.token() != null || record.cookieName() != null)) {
            return false;
        }
        if (!bridge.peerOrigin().equals(record.target().peerOrigin())) return false;
        String url = bridge.url();
        if (!isBridgeOrigin(url)) return false;
        if (!jar.setCookie(url, gate)) return false;
        if (session != null && !jar.setCookie(url, session)) {
            jar.setCookie(url, GATE_COOKIE + "=; Path=/; Max-Age=0");
            return false;
        }
        return true;
    }

    /** Expires the gate cookie of a stopped bridge; the session stays. */
    static boolean clearGate(BridgeInfo bridge, CookieJar jar) {
        if (bridge == null || jar == null || !isBridgeOrigin(bridge.url())) return false;
        return jar.setCookie(bridge.url(), GATE_COOKIE + "=; Path=/; Max-Age=0");
    }

    /** Expires the gate and the paired session when the Space is forgotten. */
    static boolean clearAll(BridgeInfo bridge, DirectRecord record, CookieJar jar) {
        if (bridge == null || jar == null || !clearGate(bridge, jar)) return false;
        return clearSession(bridge.url(), record, jar);
    }

    /**
     * Clears one peer's paired session cookie even when its bridge has already
     * stopped. Cookies are scoped by host, not by the ephemeral bridge port,
     * so a stop followed by forgetting the Space must still remove it.
     */
    static boolean clearSessionForPeer(String peerOrigin, DirectRecord record, CookieJar jar) {
        if (jar == null) return false;
        String slug = peerOrigin == null ? null : peerOrigin;
        if (slug == null) return false;
        Matcher matcher = PEER_ORIGIN.matcher(slug);
        if (!matcher.matches()) return false;
        return clearSession("http://" + HOST_PREFIX + matcher.group(1) + LOOPBACK_SUFFIX + "/", record, jar);
    }

    private static boolean clearSession(String url, DirectRecord record, CookieJar jar) {
        if (record == null) return true;
        String session = record.sessionCookieHeader();
        if (session == null) return true;
        int equals = session.indexOf('=');
        if (equals <= 0) return false;
        String name = session.substring(0, equals);
        String header = name + "=; Path=/; Max-Age=0" + (requiresSecure(name) ? "; Secure" : "");
        return jar.setCookie(url, header);
    }

    /**
     * The {@code Cookie} header a native request to {@code url} may carry:
     * the gate and the paired session, and only when {@code url} is the exact
     * bridge origin. Any other origin gets nothing, so the capability never
     * travels with a request the bridge does not answer.
     */
    static String requestCookieHeader(BridgeInfo bridge, DirectRecord record, String url) {
        if (bridge == null || !SpaceAddress.sameOrigin(bridge.url(), url)) return null;
        if (carriesUserInfo(url)) return null;
        String session = record == null ? null : record.sessionCookieHeader();
        return session == null ? bridge.gateCookieHeader() : bridge.gateCookieHeader() + "; " + session;
    }

    private static boolean carriesUserInfo(String url) {
        try {
            return new java.net.URI(url.trim()).getRawUserInfo() != null;
        } catch (java.net.URISyntaxException malformed) {
            return true;
        }
    }

    static boolean isGateHeader(String header) {
        return normalizeGateHeader(header) != null;
    }

    static boolean isSessionCookie(String header) {
        return header != null && SESSION_COOKIE.matcher(header).matches();
    }

    static String gateSecret(String gateCookieHeader) {
        String normalized = normalizeGateHeader(gateCookieHeader);
        return normalized == null ? null : normalized.substring(normalized.indexOf('=') + 1);
    }

    /** Accepts the native Set-Cookie value or the bare Cookie header, returning the latter. */
    static String normalizeGateHeader(String gateCookieHeader) {
        if (gateCookieHeader == null) return null;
        Matcher bare = GATE_HEADER.matcher(gateCookieHeader);
        if (bare.matches()) return gateCookieHeader;
        Matcher setCookie = GATE_SET_COOKIE.matcher(gateCookieHeader);
        return setCookie.matches() ? GATE_COOKIE + "=" + setCookie.group(1) : null;
    }
}
