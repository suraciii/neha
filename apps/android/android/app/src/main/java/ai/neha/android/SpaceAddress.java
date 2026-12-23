package ai.neha.android;

import java.net.URI;
import java.net.URISyntaxException;
import java.util.Locale;
import java.util.regex.Pattern;

/**
 * The address rules of the Android shell.
 *
 * <p>A Space is reached at its own origin, the same rule the desktop shell uses
 * for a remote Space: HTTPS everywhere, HTTP only on loopback for development,
 * no credentials in the address, and the invitation's path and fragment kept
 * until the Space's own page consumes them.
 *
 * <p>This class is plain Java so the rules are unit-tested without a device.
 */
final class SpaceAddress {

    static final String EMPTY = "Enter the address of your Space.";
    static final String INVALID = "Enter a Space address such as https://space.example.com.";
    static final String CREDENTIALS = "The Space address must not carry credentials.";
    static final String SCHEME = "Remote Spaces require an encrypted https:// address; only a local address on this device may use http://.";
    static final String HOST = "That address does not name a Space host.";

    private static final Pattern LOCAL_HOST = Pattern.compile("^neha-[a-f0-9]+\\.localhost$");

    private final String page;
    private final String origin;

    private SpaceAddress(String page, String origin) {
        this.page = page;
        this.origin = origin;
    }

    /** The exact page to load, including an invitation's query and fragment. */
    String page() {
        return page;
    }

    /** The origin to remember and resume, with no path, query, or fragment. */
    String origin() {
        return origin;
    }

    static SpaceAddress parse(String input) {
        String value = input == null ? "" : input.trim();
        if (value.isEmpty()) throw new IllegalArgumentException(EMPTY);
        if (value.length() > 2048) throw new IllegalArgumentException(INVALID);

        URI uri;
        try {
            uri = new URI(value);
        } catch (URISyntaxException ex) {
            throw new IllegalArgumentException(INVALID);
        }

        String scheme = uri.getScheme();
        if (scheme == null) throw new IllegalArgumentException(INVALID);
        scheme = scheme.toLowerCase(Locale.ROOT);
        if (!scheme.equals("https") && !scheme.equals("http")) {
            throw new IllegalArgumentException(INVALID);
        }
        if (uri.getRawUserInfo() != null) throw new IllegalArgumentException(CREDENTIALS);

        String host = uri.getHost();
        if (host == null || host.isEmpty()) throw new IllegalArgumentException(HOST);
        host = host.toLowerCase(Locale.ROOT);
        // URI leaves a Unicode host unresolved; the browser would accept it,
        // but the shell only dials addresses it can state exactly.
        if (host.contains(" ")) throw new IllegalArgumentException(HOST);

        if (scheme.equals("http") && !isLoopback(host)) {
            throw new IllegalArgumentException(SCHEME);
        }

        int port = uri.getPort();
        if (port < -1 || port > 65535) throw new IllegalArgumentException(INVALID);
        if ((scheme.equals("https") && port == 443) || (scheme.equals("http") && port == 80)) {
            port = -1;
        }
        // Reject a URL such as https://host?query: its path is empty and fine,
        // but an opaque form (https:foo) has no host and was already refused.
        if (uri.isOpaque()) throw new IllegalArgumentException(HOST);

        String authority = authority(host, port);
        String path = uri.getRawPath();
        if (path == null || path.isEmpty()) path = "/";
        StringBuilder page = new StringBuilder(value.length() + 8);
        page.append(scheme).append("://").append(authority).append(path);
        if (uri.getRawQuery() != null) page.append('?').append(uri.getRawQuery());
        if (uri.getRawFragment() != null) page.append('#').append(uri.getRawFragment());

        return new SpaceAddress(page.toString(), scheme + "://" + authority);
    }

    /** Whether two URLs name the same origin under the shell's rules. */
    static boolean sameOrigin(String left, String right) {
        String a = originOf(left);
        String b = originOf(right);
        return a != null && a.equals(b);
    }

    /** The cookie-scoped hostname of an absolute http(s) URL, or null. */
    static String hostnameOf(String url) {
        String origin = originOf(url);
        URI uri = origin == null ? null : parseUri(origin);
        if (uri == null) return null;
        String host = uri.getHost();
        return host == null ? null : host.toLowerCase(Locale.ROOT);
    }

    /** The hostname shown for a saved Space, including a non-default port. */
    static String labelOf(String url) {
        String origin = originOf(url);
        URI uri = origin == null ? null : parseUri(origin);
        if (uri == null) return url;
        String host = uri.getHost();
        if (host == null || host.isEmpty()) return url;
        return uri.getPort() == -1 ? host : authority(host, uri.getPort());
    }

    /**
     * Whether two addresses name the same already-loaded document. A fragment
     * change may not produce a new WebView commit callback, so the shell can
     * reveal the existing document immediately. An exact retry still waits for
     * a commit because the hidden document may be the failed one.
     */
    static boolean sameDocument(String current, String next) {
        if (current == null || next == null || current.equals(next)) return false;
        return documentUrl(current).equals(documentUrl(next));
    }

    /** The normalized origin of an absolute http(s) URL, or null. */
    static String originOf(String url) {
        if (url == null) return null;
        try {
            URI uri = new URI(url.trim());
            String scheme = uri.getScheme();
            if (scheme == null) return null;
            scheme = scheme.toLowerCase(Locale.ROOT);
            if (!scheme.equals("https") && !scheme.equals("http")) return null;
            String host = uri.getHost();
            if (host == null || host.isEmpty()) return null;
            host = host.toLowerCase(Locale.ROOT);
            int port = uri.getPort();
            if ((scheme.equals("https") && port == 443) || (scheme.equals("http") && port == 80)) {
                port = -1;
            }
            return scheme + "://" + authority(host, port);
        } catch (URISyntaxException ex) {
            return null;
        }
    }

    /**
     * Whether a loaded page is the canonical host a loopback Space redirects to.
     *
     * <p>The desktop shell makes the same exception: a local Space answers on
     * {@code 127.0.0.1:<port>} and redirects this origin to the stable
     * {@code neha-<hash>.localhost} host it serves. Both names reach one Space,
     * so the shell saves the canonical one.
     */
    static boolean canonicalLocalRedirect(String savedOrigin, String shownUrl) {
        if (savedOrigin == null || shownUrl == null) return false;
        URI rawSaved = parseUri(savedOrigin.trim());
        URI rawShown = parseUri(shownUrl.trim());
        if (rawSaved == null || rawShown == null) return false;
        if (rawSaved.getRawUserInfo() != null || rawShown.getRawUserInfo() != null) return false;
        String saved = originOf(savedOrigin);
        String shown = originOf(shownUrl);
        if (saved == null || shown == null) return false;
        URI savedUri = parseUri(saved);
        URI next = parseUri(shown);
        if (savedUri == null || next == null) return false;
        if (!"http".equalsIgnoreCase(savedUri.getScheme())) return false;
        if (!"http".equalsIgnoreCase(next.getScheme())) return false;
        int savedPort = savedUri.getPort();
        int nextPort = next.getPort();
        if (!validPort(savedPort) || !validPort(nextPort)) return false;
        String savedHost = savedUri.getHost();
        String nextHost = next.getHost();
        if (savedHost == null || nextHost == null) return false;
        if (savedPort != nextPort) return false;
        if (!isLoopbackAddress(savedHost)) return false;
        return LOCAL_HOST.matcher(nextHost.toLowerCase(Locale.ROOT)).matches();
    }

    private static boolean validPort(int port) {
        return port >= -1 && port <= 65535;
    }

    static boolean isLoopback(String host) {
        if (host == null || host.isEmpty()) return false;
        String value = host.toLowerCase(Locale.ROOT);
        if (value.startsWith("[") && value.endsWith("]")) {
            value = value.substring(1, value.length() - 1);
        }
        return value.equals("localhost") || value.endsWith(".localhost")
            || value.equals("127.0.0.1") || value.equals("::1");
    }

    private static boolean isLoopbackAddress(String host) {
        String value = host.toLowerCase(Locale.ROOT);
        return value.equals("127.0.0.1") || value.equals("localhost") || value.equals("[::1]");
    }

    private static URI parseUri(String value) {
        if (value == null) return null;
        try {
            return new URI(value);
        } catch (URISyntaxException ex) {
            return null;
        }
    }

    private static String documentUrl(String value) {
        int fragment = value.indexOf('#');
        return fragment >= 0 ? value.substring(0, fragment) : value;
    }

    private static String authority(String host, int port) {
        String value = host;
        if (value.contains(":") && !value.startsWith("[")) {
            value = "[" + value + "]";
        }
        return port == -1 ? value : value + ":" + port;
    }
}
