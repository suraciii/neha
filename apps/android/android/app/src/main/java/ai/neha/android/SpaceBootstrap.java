package ai.neha.android;

import java.io.UnsupportedEncodingException;
import java.net.URI;
import java.net.URISyntaxException;
import java.net.URLDecoder;
import java.util.Locale;
import java.util.Set;
import java.util.regex.Pattern;

/**
 * Bootstrap discovery, root-domain boundary, handoff, and cookie rules for the
 * Android shell.
 *
 * <p>This class is plain Java with no Android or JSON library dependency so
 * every rule compiles under Java 8 and is unit-tested without a device.
 */
final class SpaceBootstrap {

    static final String MODE_SINGLE_ORIGIN = "single_origin";
    static final String MODE_SUBDOMAIN = "subdomain";

    private static final Pattern DNS_LABEL = Pattern.compile("^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$");
    private static final Pattern ALL_DIGITS = Pattern.compile("^[0-9]+$");
    private static final int MAX_JSON_DEPTH = 32;

    private final String addressMode;
    private final String rootOrigin;
    private final boolean customDomain;

    private SpaceBootstrap(String addressMode, String rootOrigin, boolean customDomain) {
        this.addressMode = addressMode;
        this.rootOrigin = rootOrigin;
        this.customDomain = customDomain;
    }

    /** A validated one-time handoff from a deployment root to a Space origin. */
    static final class Handoff {

        private final String origin;
        private final String url;
        private final boolean customDomain;

        Handoff(String origin, String url) {
            this(origin, url, false);
        }

        Handoff(String origin, String url, boolean customDomain) {
            this.origin = origin;
            this.url = url;
            this.customDomain = customDomain;
        }

        /** The Space origin to remember; never carries {@code /__auth} or the handoff code. */
        String origin() {
            return origin;
        }

        /** The exact handoff URL to load once in the Space WebView. */
        String url() {
            return url;
        }

        /** Whether this handoff targets a verified custom Space domain rather than a direct subdomain. */
        boolean isCustomDomain() {
            return customDomain;
        }
    }

    String addressMode() {
        return addressMode;
    }

    String rootOrigin() {
        return rootOrigin;
    }

    boolean isCustomDomain() {
        return customDomain;
    }

    boolean isSingleOrigin() {
        return MODE_SINGLE_ORIGIN.equals(addressMode);
    }

    boolean isSubdomain() {
        return MODE_SUBDOMAIN.equals(addressMode) && rootOrigin != null;
    }

    /**
     * Validates and constructs bootstrap metadata for a Space origin.
     *
     * <p>Subdomain mode fails closed unless {@code rootOrigin} is a valid clean
     * root origin and {@code spaceOrigin} is a direct single-label subdomain of it.
     */
    static SpaceBootstrap of(String spaceOrigin, String addressMode, String rootOrigin) {
        return of(spaceOrigin, addressMode, rootOrigin, false);
    }

    /**
     * Validates bootstrap metadata, accepting a custom HTTPS domain outside
     * {@code rootOrigin}'s subdomain namespace only when {@code customDomainVerified}
     * is true (mutually attested by {@code rootOrigin}).
     */
    static SpaceBootstrap of(
        String spaceOrigin,
        String addressMode,
        String rootOrigin,
        boolean customDomainVerified
    ) {
        String normalizedSpace = parseOrigin(spaceOrigin);
        if (normalizedSpace == null || addressMode == null) return null;
        if (MODE_SINGLE_ORIGIN.equals(addressMode)) {
            return new SpaceBootstrap(MODE_SINGLE_ORIGIN, null, false);
        }
        if (MODE_SUBDOMAIN.equals(addressMode)) {
            String normalizedRoot = normalizeRootOrigin(rootOrigin);
            if (normalizedRoot == null) return null;
            if (isDirectSubdomainOf(normalizedSpace, normalizedRoot)) {
                return new SpaceBootstrap(MODE_SUBDOMAIN, normalizedRoot, false);
            }
            if (customDomainVerified && isCustomSpaceOrigin(normalizedSpace, normalizedRoot)) {
                return new SpaceBootstrap(MODE_SUBDOMAIN, normalizedRoot, true);
            }
            return null;
        }
        return null;
    }

    /**
     * Extracts an unverified {@code root_origin} from a subdomain bootstrap JSON
     * when {@code spaceOrigin} is a candidate custom Space domain, so the caller
     * can mutually attest it against {@code root_origin} over HTTPS.
     */
    static String extractCustomDomainRootCandidate(String spaceOrigin, String json) {
        String normalizedSpace = parseOrigin(spaceOrigin);
        if (normalizedSpace == null) return null;
        Topology topology = readTopology(json);
        if (topology == null || !MODE_SUBDOMAIN.equals(topology.addressMode)) return null;
        String normalizedRoot = normalizeRootOrigin(topology.rootOrigin);
        if (normalizedRoot == null || !isCustomSpaceOrigin(normalizedSpace, normalizedRoot)) {
            return null;
        }
        return normalizedRoot;
    }

    /**
     * The normalized deployment root when {@code origin} is itself the root of a
     * Subdomain deployment, judged by its {@code /api/host/config} answer.
     *
     * <p>A deployment root is the Account's entry point, not a Space: it serves
     * the bridge-less Console and answers no Space bootstrap of its own. Only a
     * {@code subdomain} answer that names {@code origin} as its own root
     * qualifies, so a Space subdomain beneath some root never does.
     */
    static String deploymentRoot(String origin, String hostConfigJson) {
        String normalizedOrigin = normalizeRootOrigin(origin);
        if (normalizedOrigin == null) return null;
        Topology topology = readTopology(hostConfigJson);
        if (topology == null || !MODE_SUBDOMAIN.equals(topology.addressMode)) return null;
        String normalizedRoot = normalizeRootOrigin(topology.rootOrigin);
        return normalizedOrigin.equals(normalizedRoot) ? normalizedRoot : null;
    }

    /**
     * Whether {@code candidateUrl} is a clean custom HTTPS origin distinct from
     * {@code rootOrigin} and its subdomain namespace (same port, DNS hostname
     * only, no IP literal, localhost, or credentials).
     */
    static boolean isCustomSpaceOrigin(String candidateUrl, String rootOrigin) {
        String root = normalizeRootOrigin(rootOrigin);
        if (root == null || candidateUrl == null) return false;
        URI rootUri = parseUri(root);
        URI candidateUri = parseUri(candidateUrl.trim());
        if (rootUri == null || candidateUri == null) return false;
        String rootScheme = rootUri.getScheme();
        String candScheme = candidateUri.getScheme();
        if (!"https".equalsIgnoreCase(rootScheme) || !"https".equalsIgnoreCase(candScheme)) {
            return false;
        }
        if (candidateUri.getRawUserInfo() != null) return false;
        int rootPort = rootUri.getPort() == -1 ? 443 : rootUri.getPort();
        int candPort = candidateUri.getPort() == -1 ? 443 : candidateUri.getPort();
        if (rootPort != candPort) return false;
        String rawRootHost = rootUri.getHost();
        String rawCandHost = candidateUri.getHost();
        if (rawRootHost == null || rawCandHost == null) return false;
        String rootHost = rawRootHost.toLowerCase(Locale.ROOT).replaceAll("\\.+$", "");
        String candHost = rawCandHost.toLowerCase(Locale.ROOT).replaceAll("\\.+$", "");
        if (!isValidPublicDnsHost(rootHost) || !isValidPublicDnsHost(candHost)) return false;
        if (candHost.equals(rootHost) || candHost.endsWith("." + rootHost)) {
            return false;
        }
        return true;
    }

    private static boolean isValidPublicDnsHost(String host) {
        if (host == null || host.isEmpty() || host.length() > 253) return false;
        if ("localhost".equals(host) || host.endsWith(".localhost")) return false;
        if (host.indexOf(':') >= 0 || host.startsWith("[")) return false;
        String[] labels = host.split("\\.", -1);
        if (labels.length < 2) return false;
        for (String label : labels) {
            if (!DNS_LABEL.matcher(label).matches()) return false;
        }
        return !ALL_DIGITS.matcher(labels[labels.length - 1]).matches();
    }

    /**
     * Parses a bootstrap or host-config JSON response for {@code spaceOrigin}.
     *
     * <p>Extra fields such as {@code ux_mode} or {@code deployment_mode} are
     * tolerated and skipped. Malformed JSON, unknown modes, or spoofed root
     * origins return {@code null}.
     */
    static SpaceBootstrap parse(String spaceOrigin, String json) {
        if (parseOrigin(spaceOrigin) == null) return null;
        Topology topology = readTopology(json);
        if (topology == null) return null;
        return of(spaceOrigin, topology.addressMode, topology.rootOrigin);
    }

    /** The two addressing fields a bootstrap or host-config answer carries. */
    private static final class Topology {

        private final String addressMode;
        private final String rootOrigin;

        Topology(String addressMode, String rootOrigin) {
            this.addressMode = addressMode;
            this.rootOrigin = rootOrigin;
        }
    }

    /**
     * Reads {@code address_mode} and {@code root_origin} from one JSON answer.
     *
     * <p>A duplicate or mistyped field is a malformed answer, never a later
     * value that overwrites an earlier one.
     */
    private static Topology readTopology(String json) {
        if (json == null) return null;
        try {
            Json parser = new Json(json);
            parser.expect('{');
            String addressMode = null;
            String rootOrigin = null;
            boolean seenAddressMode = false;
            boolean seenRootOrigin = false;
            parser.whitespace();
            if (!parser.consume('}')) {
                do {
                    String key = parser.string();
                    parser.expect(':');
                    if ("address_mode".equals(key)) {
                        if (seenAddressMode) return null;
                        seenAddressMode = true;
                        addressMode = parser.string();
                    } else if ("root_origin".equals(key)) {
                        if (seenRootOrigin) return null;
                        seenRootOrigin = true;
                        rootOrigin = parser.nullableString();
                    } else {
                        parser.skipValue(0);
                    }
                } while (parser.consume(','));
                parser.expect('}');
            }
            parser.finish();
            return new Topology(addressMode, rootOrigin);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    /**
     * Normalizes a clean deployment root origin, or returns {@code null}.
     *
     * <p>Accepts an HTTPS domain origin or loopback {@code http://localhost}
     * origin with no path beyond {@code /}, no query, no fragment, and no
     * credentials. Rejects IP literals and single-label public TLDs.
     */
    static String normalizeRootOrigin(String rootOrigin) {
        if (rootOrigin == null) return null;
        SpaceAddress parsed;
        try {
            parsed = SpaceAddress.parse(rootOrigin);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
        if (!parsed.page().equals(parsed.origin() + "/")) return null;
        URI uri = parseUri(parsed.origin());
        if (uri == null) return null;
        String scheme = uri.getScheme();
        String host = uri.getHost();
        if (scheme == null || host == null || host.isEmpty()) return null;
        host = host.toLowerCase(Locale.ROOT);
        if ("http".equals(scheme)) {
            return "localhost".equals(host) ? parsed.origin() : null;
        }
        if (!"https".equals(scheme)) return null;
        if ("localhost".equals(host)) return parsed.origin();
        if (host.startsWith("[")) return null;
        String[] labels = host.split("\\.", -1);
        if (labels.length < 2) return null;
        for (String label : labels) {
            if (!DNS_LABEL.matcher(label).matches()) return null;
        }
        if (ALL_DIGITS.matcher(labels[labels.length - 1]).matches()) return null;
        return parsed.origin();
    }

    /**
     * Whether {@code candidateUrl} sits exactly one valid DNS label beneath
     * {@code rootOrigin} on the same scheme and port, with no credentials.
     */
    static boolean isDirectSubdomainOf(String candidateUrl, String rootOrigin) {
        String normalizedRoot = normalizeRootOrigin(rootOrigin);
        String normalizedCandidate = parseOrigin(candidateUrl);
        if (normalizedRoot == null || normalizedCandidate == null) return false;
        URI rootUri = parseUri(normalizedRoot);
        URI candidateUri = parseUri(normalizedCandidate);
        if (rootUri == null || candidateUri == null) return false;
        if (!rootUri.getScheme().equals(candidateUri.getScheme())) return false;
        if (rootUri.getPort() != candidateUri.getPort()) return false;
        String rootHost = rootUri.getHost().toLowerCase(Locale.ROOT);
        String candidateHost = candidateUri.getHost().toLowerCase(Locale.ROOT);
        String suffix = "." + rootHost;
        if (!candidateHost.endsWith(suffix)) return false;
        String label = candidateHost.substring(0, candidateHost.length() - suffix.length());
        return DNS_LABEL.matcher(label).matches();
    }

    /**
     * Builds the direct-subdomain origin for one catalog address beneath
     * {@code rootOrigin}, or {@code null} when the address or root is invalid.
     */
    static String subdomainOrigin(String rootOrigin, String address) {
        String root = normalizeRootOrigin(rootOrigin);
        if (root == null || address == null) return null;
        String label = address.trim().toLowerCase(Locale.ROOT);
        if (!DNS_LABEL.matcher(label).matches()) return null;
        URI uri = parseUri(root);
        if (uri == null || uri.getHost() == null) return null;
        String host = uri.getHost().toLowerCase(Locale.ROOT);
        int port = uri.getPort();
        String candidate =
            uri.getScheme()
                + "://"
                + label
                + "."
                + host
                + (port == -1 ? "" : ":" + port);
        return isDirectSubdomainOf(candidate, root) ? candidate : null;
    }

    /** Whether {@code url} stays on the validated {@code rootOrigin} with no credentials. */
    static boolean isRootOriginUrl(String rootOrigin, String url) {
        String normalizedRoot = normalizeRootOrigin(rootOrigin);
        String normalizedUrl = parseOrigin(url);
        return normalizedRoot != null && normalizedRoot.equals(normalizedUrl);
    }

    /**
     * Resolves the page URL to open in a multi-Space deployment's root overlay.
     *
     * <p>A requested page on {@code rootOrigin} is preserved, except a bare
     * root path ({@code /} or empty, with no query or fragment) rewrites to
     * {@code /console} so users land in the Console instead of the public
     * landing page. An absent or unrelated URL falls back to
     * {@code /console/spaces}.
     */
    static String resolveDeploymentRootPage(String rootOrigin, String pageUrl) {
        String normalizedRoot = normalizeRootOrigin(rootOrigin);
        if (normalizedRoot == null) return null;
        if (pageUrl == null || !isRootOriginUrl(normalizedRoot, pageUrl)) {
            return normalizedRoot + "/console/spaces";
        }
        URI uri = parseUri(pageUrl.trim());
        if (uri != null) {
            String rawPath = uri.getRawPath();
            boolean bareRootPath = rawPath == null || rawPath.isEmpty() || "/".equals(rawPath);
            boolean emptyQuery = uri.getRawQuery() == null || uri.getRawQuery().isEmpty();
            boolean emptyFragment = uri.getRawFragment() == null || uri.getRawFragment().isEmpty();
            if (bareRootPath && emptyQuery && emptyFragment) {
                return normalizedRoot + "/console";
            }
        }
        return pageUrl;
    }

    /**
     * Whether {@code pathname} belongs to the Hosted Console's routes.
     *
     * <p>The Console owns {@code /console} and its sections, the entry files
     * {@code /console.html} and {@code /host.html}, and the top-level pages
     * earlier releases used ({@code /admin*}, {@code /account},
     * {@code /your-spaces}). Matching is strict about segment boundaries, so
     * {@code /console-other}, {@code /administrator}, and
     * {@code /account-extra} stay ordinary Space paths; a trailing slash names
     * the same page. This mirrors the Control Plane's {@code is_console_path}
     * and the Desktop shell's {@code isConsolePath}.
     */
    static boolean isConsolePath(String pathname) {
        String path = normalizePath(pathname);
        if (path == null) return false;
        return "/console".equals(path)
            || "/console.html".equals(path)
            || "/host.html".equals(path)
            || path.startsWith("/console/")
            || "/admin".equals(path)
            || path.startsWith("/admin/")
            || "/account".equals(path)
            || "/your-spaces".equals(path);
    }

    /**
     * Whether {@code url} is the canonical root login redirect for a Space:
     * same origin as {@code rootOrigin}, path {@code /login}, a single nonempty
     * {@code space} query parameter, and no fragment or credentials.
     */
    static boolean isCanonicalRootLogin(String rootOrigin, String url) {
        if (url == null || url.indexOf('#') >= 0) return false;
        if (!isRootOriginUrl(rootOrigin, url)) return false;
        URI uri = parseUri(url.trim());
        if (uri == null || !"/login".equals(uri.getRawPath())) return false;
        return hasSingleNonEmptyQueryParam(uri.getRawQuery(), "space");
    }

    /**
     * Whether a Space WebView navigation to {@code url} is an allowed handoff to
     * its validated deployment root overlay.
     */
    static boolean isSpaceToRootTarget(String rootOrigin, String url) {
        if (isCanonicalRootLogin(rootOrigin, url)) return true;
        if (!isRootOriginUrl(rootOrigin, url)) return false;
        URI uri = parseUri(url.trim());
        if (uri == null) return false;
        String path = normalizePath(uri.getRawPath());
        if (path == null) return false;
        // Deliberately narrower than isRootEntryPath: these are the root pages a
        // Space may hand over. Setup and reset stay in the Space's own view so
        // this fix changes nothing about when a Space page hands off.
        return isConsolePath(path)
            || "/space-invite".equals(path)
            || "/invite".equals(path)
            || "/device".equals(path);
    }

    /**
     * Whether {@code url} could name a deployment root, judged without knowing
     * any origin.
     *
     * <p>A shell that must probe an unknown address uses this to spend the probe
     * only where a root is plausible: a bare origin is how a root is usually
     * shared, and every other candidate is one of the root's own entry pages.
     * Ordinary Space pages keep their immediate handling instead of waiting on a
     * probe that cannot change their meaning.
     */
    static boolean mayNameDeploymentRoot(String url) {
        if (url == null) return false;
        URI uri = parseUri(url.trim());
        if (uri == null) return false;
        String path = normalizePath(uri.getRawPath());
        return "/".equals(path) || isRootEntryPath(path);
    }

    /**
     * Whether a normalized path is one the deployment root itself serves.
     *
     * <p>The Console and its legacy entry files, plus the Account and Space
     * pages a root hosts: invitations, setup, sign-in, reset, and device
     * approval. A Subdomain Space serves ordinary Space pages at every other
     * path, so this is what tells the two apart without knowing any origin.
     */
    private static boolean isRootEntryPath(String path) {
        if (path == null) return false;
        return isConsolePath(path)
            || "/space-invite".equals(path)
            || "/invite".equals(path)
            || "/register".equals(path)
            || "/setup".equals(path)
            || "/login".equals(path)
            || "/reset".equals(path)
            || "/device".equals(path);
    }

    /**
     * Whether {@code url} is a Hosted Console page running in the Space's own
     * WebView.
     *
     * <p>A single-origin Space shares its origin with the deployment root, so
     * its Console runs in the Space WebView. A Subdomain Space keeps the
     * Console on the validated root origin, which the shell opens in its root
     * overlay; a {@code /console/...} path on the Space subdomain is an
     * ordinary Space path. A Space whose bootstrap is not known yet is judged
     * by its origin and path, since the Console may be what it is showing.
     */
    static boolean isConsolePage(String spaceOrigin, SpaceBootstrap bootstrap, String url) {
        if (bootstrap != null && bootstrap.isSubdomain()) return false;
        String normalizedSpace = parseOrigin(spaceOrigin);
        String normalizedUrl = parseOrigin(url);
        if (normalizedSpace == null || !normalizedSpace.equals(normalizedUrl)) return false;
        URI uri = parseUri(url.trim());
        return uri != null && isConsolePath(uri.getRawPath());
    }

    /**
     * Validates a one-time Space handoff URL from {@code rootOrigin}: direct
     * subdomain of {@code rootOrigin}, path {@code /__auth}, exactly one
     * nonempty {@code code} query parameter, at most one {@code to=settings}
     * parameter, no other parameters, and no fragment or credentials.
     */
    static Handoff parseSpaceHandoff(String rootOrigin, String url) {
        return parseSpaceHandoff(rootOrigin, url, null);
    }

    /**
     * Validates a one-time Space handoff URL from {@code rootOrigin}, also
     * admitting custom Space origins explicitly attested in
     * {@code allowedCustomOrigins}.
     */
    static Handoff parseSpaceHandoff(
        String rootOrigin,
        String url,
        Set<String> allowedCustomOrigins
    ) {
        if (url == null || url.indexOf('#') >= 0) return null;
        SpaceAddress parsed;
        try {
            parsed = SpaceAddress.parse(url);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
        boolean directSubdomain = isDirectSubdomainOf(url, rootOrigin);
        boolean customDomain =
            !directSubdomain
                && allowedCustomOrigins != null
                && allowedCustomOrigins.contains(parsed.origin())
                && isCustomSpaceOrigin(url, rootOrigin);
        if (!directSubdomain && !customDomain) return null;
        URI uri = parseUri(url.trim());
        if (uri == null || !"/__auth".equals(uri.getRawPath())) return null;
        if (!isHandoffQuery(uri.getRawQuery())) return null;
        return new Handoff(parsed.origin(), parsed.page(), customDomain);
    }

    /**
     * Parses a syntactically valid custom-domain {@code /__auth?code=…}
     * candidate so the shell can verify ownership with {@code rootOrigin}
     * before loading it.
     */
    static Handoff parseCustomHandoffCandidate(String rootOrigin, String url) {
        if (url == null || url.indexOf('#') >= 0) return null;
        if (!isCustomSpaceOrigin(url, rootOrigin)) return null;
        SpaceAddress parsed;
        try {
            parsed = SpaceAddress.parse(url);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
        URI uri = parseUri(url.trim());
        if (uri == null || !"/__auth".equals(uri.getRawPath())) return null;
        if (!isHandoffQuery(uri.getRawQuery())) return null;
        return new Handoff(parsed.origin(), parsed.page(), true);
    }

    /** Whether {@code url} carries the transient {@code /__auth} handoff path. */
    static boolean isHandoffPath(String url) {
        if (url == null) return false;
        URI uri = parseUri(url.trim());
        return uri != null && "/__auth".equals(uri.getRawPath());
    }

    /** Whether a cookie name belongs to a Space session rather than the deployment root. */
    static boolean isSpaceCookieName(String name) {
        return name != null && (
            name.startsWith("neha_session_")
                || name.startsWith("neha_space_")
                || name.startsWith("__Host-neha_space_")
        );
    }

    /** Whether a cookie name is the Host Session cookie used on SingleOrigin deployments. */
    static boolean isHostCookieName(String name) {
        return "neha_host".equals(name) || "__Host-neha_host".equals(name);
    }

    /** Extracts only non-empty Space session cookies from a {@code Cookie} header. */
    static String spaceCookies(String cookieHeader) {
        return filterCookies(cookieHeader, false);
    }

    /** Extracts only non-empty Host session cookies from a {@code Cookie} header. */
    static String hostCookies(String cookieHeader) {
        return filterCookies(cookieHeader, true);
    }

    /** Builds the {@code Set-Cookie} expiry header for a verified cookie on {@code origin}. */
    static String expireCookieHeader(String origin, String name) {
        if (name == null || name.isEmpty()) return null;
        boolean secure = (origin != null && origin.startsWith("https://"))
            || name.startsWith("__Host-");
        return name + "=; Max-Age=0; Path=/" + (secure ? "; Secure" : "");
    }

    private static String filterCookies(String header, boolean hostOnly) {
        if (header == null || header.isEmpty()) return null;
        StringBuilder kept = new StringBuilder();
        for (String part : header.split(";")) {
            int equals = part.indexOf('=');
            if (equals <= 0) continue;
            String name = part.substring(0, equals).trim();
            String value = part.substring(equals + 1).trim();
            if (name.isEmpty() || value.isEmpty()) continue;
            boolean match = hostOnly ? isHostCookieName(name) : isSpaceCookieName(name);
            if (!match) continue;
            if (kept.length() > 0) kept.append("; ");
            kept.append(name).append('=').append(value);
        }
        return kept.length() == 0 ? null : kept.toString();
    }

    private static String parseOrigin(String url) {
        if (url == null) return null;
        try {
            return SpaceAddress.parse(url).origin();
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    /** Trims trailing slashes from a path so a trailing slash names the same page. */
    private static String normalizePath(String path) {
        if (path == null) return null;
        if (path.isEmpty()) return "/";
        int end = path.length();
        while (end > 1 && path.charAt(end - 1) == '/') end--;
        return end == path.length() ? path : path.substring(0, end);
    }

    private static boolean hasSingleNonEmptyQueryParam(String rawQuery, String paramName) {
        if (rawQuery == null || rawQuery.isEmpty()) return false;
        int matches = 0;
        String matchedValue = null;
        for (String part : rawQuery.split("&", -1)) {
            if (part.isEmpty()) continue;
            int equals = part.indexOf('=');
            String rawKey = equals >= 0 ? part.substring(0, equals) : part;
            String rawValue = equals >= 0 ? part.substring(equals + 1) : "";
            String key = decodeQueryComponent(rawKey);
            String value = decodeQueryComponent(rawValue);
            if (key == null || value == null) return false;
            if (paramName.equals(key)) {
                matches++;
                matchedValue = value;
            }
        }
        return matches == 1 && matchedValue != null && !matchedValue.trim().isEmpty();
    }

    /**
     * Whether {@code rawQuery} is exactly one nonempty {@code code} plus an
     * optional {@code to=settings}.
     *
     * <p>Empty segments, unknown names, duplicate names, an empty value, and
     * any other {@code to} value are rejected: a Console settings link may
     * name only its own destination, never an arbitrary one.
     */
    private static boolean isHandoffQuery(String rawQuery) {
        if (rawQuery == null || rawQuery.isEmpty()) return false;
        int codeCount = 0;
        int toCount = 0;
        String codeValue = null;
        String toValue = null;
        for (String part : rawQuery.split("&", -1)) {
            if (part.isEmpty()) return false;
            int equals = part.indexOf('=');
            if (equals < 0) return false;
            String key = decodeQueryComponent(part.substring(0, equals));
            String value = decodeQueryComponent(part.substring(equals + 1));
            if (key == null || value == null) return false;
            if ("code".equals(key)) {
                codeCount++;
                codeValue = value;
            } else if ("to".equals(key)) {
                toCount++;
                toValue = value;
            } else {
                return false;
            }
        }
        return codeCount == 1
            && codeValue != null
            && !codeValue.trim().isEmpty()
            && toCount <= 1
            && (toCount == 0 || "settings".equals(toValue));
    }

    private static String decodeQueryComponent(String raw) {
        try {
            return URLDecoder.decode(raw, "UTF-8");
        } catch (IllegalArgumentException | UnsupportedEncodingException invalid) {
            return null;
        }
    }

    private static URI parseUri(String value) {
        if (value == null) return null;
        try {
            return new URI(value);
        } catch (URISyntaxException invalid) {
            return null;
        }
    }

    /** Minimal strict RFC 8259 JSON reader with value skipping; no org.json needed. */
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
                char character = source.charAt(offset);
                if (character != ' ' && character != '\n' && character != '\r' && character != '\t') break;
                offset++;
            }
        }

        String string() {
            expect('"');
            StringBuilder value = new StringBuilder();
            while (offset < source.length()) {
                char character = source.charAt(offset++);
                if (character == '"') return value.toString();
                if (character < 0x20) throw invalid();
                if (character != '\\') {
                    value.append(character);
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
                        for (int index = 0; index < hex.length(); index++) {
                            if (!isHex(hex.charAt(index))) throw invalid();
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
            char current = source.charAt(offset);
            if (current == '"') {
                string();
            } else if (current == '{') {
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
            } else if (current == '[') {
                offset++;
                whitespace();
                if (!consume(']')) {
                    do {
                        skipValue(depth + 1);
                    } while (consume(','));
                    expect(']');
                }
            } else if (current == 't') {
                literal("true");
            } else if (current == 'f') {
                literal("false");
            } else if (current == 'n') {
                literal("null");
            } else if (current == '-' || isDigit(current)) {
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

        private static boolean isDigit(char character) {
            return character >= '0' && character <= '9';
        }

        private static boolean isHex(char character) {
            return isDigit(character)
                || (character >= 'a' && character <= 'f')
                || (character >= 'A' && character <= 'F');
        }

        private static IllegalArgumentException invalid() {
            return new IllegalArgumentException("Invalid bootstrap JSON.");
        }
    }
}
