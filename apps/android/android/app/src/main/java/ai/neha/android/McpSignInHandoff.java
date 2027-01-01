package ai.neha.android;

import java.net.URI;
import java.net.URISyntaxException;
import java.util.regex.Pattern;

/**
 * Pure Java 8 rules for handing an MCP sign-in bind URL to Chrome Custom Tabs.
 *
 * <p>The Space page opens the first-party bind URL with a one-time ticket.
 * Instead of loading it in the bridge-free auth WebView, the shell hands the
 * ticketed URL to Chrome Custom Tabs (falling back to the system browser) and
 * adds the {@code app_return=android} marker so the Space's finished callback
 * page returns through the fixed zero-secret {@code neha://auth-done} deep
 * link. The deep link only brings the app forward; it carries no credential
 * or target URL.
 */
final class McpSignInHandoff {

    static final String APP_RETURN_PARAM = "app_return";
    static final String APP_RETURN_ANDROID = "android";

    private static final Pattern SIGN_IN_ID = Pattern.compile("^[A-Za-z0-9-]{1,64}$");
    private static final Pattern BIND_TICKET = Pattern.compile("^[A-Za-z0-9_-]{22,128}$");

    private McpSignInHandoff() {}

    /**
     * Returns the ticketed same-origin bind URL with {@code app_return=android}
     * appended, or {@code null} when {@code url} is not a bind URL carrying a
     * sign-in id and a one-time ticket.
     *
     * <p>Callers pass a URL already known to belong to the active Space; this
     * method still validates the exact bind path, the ticket shape, and the
     * absence of a fragment or an existing return marker.
     */
    static String androidBindUrl(String url) {
        if (url == null) return null;
        SpaceAddress parsed;
        try {
            parsed = SpaceAddress.parse(url);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
        // A Direct Space's bridge and peer origins belong to the in-app
        // WebView: the bridge gate cookie is only in Android's CookieManager
        // and .p2p.neha.invalid is not resolvable by an external browser.
        String origin = parsed.origin();
        if (BridgeGate.isBridgeOrigin(origin)) return null;
        String host = SpaceAddress.hostnameOf(origin);
        if (host != null && host.endsWith(DirectTarget.PEER_SUFFIX)) return null;
        URI uri = parseUri(parsed.page());
        if (uri == null || uri.isOpaque()) return null;
        String path = uri.getRawPath();
        if (!Endpoints.Space.MCP_SIGNIN_BIND.equals(path)) return null;
        if (uri.getRawFragment() != null) return null;
        String rawQuery = uri.getRawQuery();
        if (rawQuery == null || rawQuery.isEmpty()) return null;
        String signIn = null;
        String ticket = null;
        for (String part : rawQuery.split("&", -1)) {
            if (part.isEmpty()) return null;
            int eq = part.indexOf('=');
            if (eq <= 0) return null;
            String key = part.substring(0, eq);
            String value = part.substring(eq + 1);
            if ("sign_in".equals(key)) {
                if (signIn != null) return null;
                signIn = value;
            } else if ("ticket".equals(key)) {
                if (ticket != null) return null;
                ticket = value;
            } else {
                return null;
            }
        }
        if (signIn == null || !SIGN_IN_ID.matcher(signIn).matches()) return null;
        if (ticket == null || !BIND_TICKET.matcher(ticket).matches()) return null;
        return parsed.page() + "&" + APP_RETURN_PARAM + "=" + APP_RETURN_ANDROID;
    }

    private static URI parseUri(String value) {
        try {
            return new URI(value);
        } catch (URISyntaxException invalid) {
            return null;
        }
    }
}
