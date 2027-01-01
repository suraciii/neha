package ai.neha.android;

import java.util.Locale;

/**
 * Decides which URIs the Android shell may hand off via {@code ACTION_VIEW}.
 *
 * <p>Plain Java so the allowlist is unit-tested without Android. Only explicit
 * web, email, and telephone schemes are allowed ({@code https}, {@code http},
 * {@code mailto}, {@code tel}); dangerous or internal schemes such as
 * {@code file}, {@code content}, {@code intent}, {@code neha},
 * {@code javascript}, {@code data}, {@code blob}, and {@code market} are
 * refused.
 */
final class ExternalUriPolicy {

    private ExternalUriPolicy() {}

    static boolean isAllowed(String rawUri) {
        if (rawUri == null || rawUri.isEmpty()) return false;
        for (int i = 0; i < rawUri.length(); i++) {
            char ch = rawUri.charAt(i);
            if (ch <= 0x1F || ch == 0x7F || Character.isISOControl(ch)) return false;
        }
        int colon = rawUri.indexOf(':');
        if (colon <= 0) return false;
        String scheme = rawUri.substring(0, colon).toLowerCase(Locale.ROOT);
        String rest = rawUri.substring(colon + 1);
        switch (scheme) {
            case "https":
            case "http":
                return isAllowedWebUri(rawUri, rest);
            case "mailto":
                return !rest.startsWith("//") && !rest.trim().isEmpty();
            case "tel":
                return !rest.startsWith("//") && containsDigit(rest);
            default:
                return false;
        }
    }

    private static boolean isAllowedWebUri(String rawUri, String rest) {
        if (!rest.startsWith("//")) return false;
        for (int i = 0; i < rawUri.length(); i++) {
            if (Character.isWhitespace(rawUri.charAt(i))) return false;
        }
        String afterSlashes = rest.substring(2);
        int authorityEnd = afterSlashes.length();
        for (int i = 0; i < afterSlashes.length(); i++) {
            char ch = afterSlashes.charAt(i);
            if (ch == '/' || ch == '?' || ch == '#') {
                authorityEnd = i;
                break;
            }
        }
        String authority = afterSlashes.substring(0, authorityEnd);
        if (authority.indexOf('\\') >= 0) return false;
        int userinfoEnd = authority.indexOf('@');
        if (userinfoEnd >= 0) authority = authority.substring(userinfoEnd + 1);
        return hasValidHostAndPort(authority);
    }

    private static boolean hasValidHostAndPort(String hostPort) {
        if (hostPort.isEmpty()) return false;
        String port = null;
        if (hostPort.charAt(0) == '[') {
            int close = hostPort.indexOf(']');
            if (close < 0) return false;
            if (!isValidIpv6Literal(hostPort.substring(1, close))) return false;
            String remainder = hostPort.substring(close + 1);
            if (!remainder.isEmpty()) {
                if (remainder.charAt(0) != ':') return false;
                port = remainder.substring(1);
            }
        } else {
            int colon = hostPort.indexOf(':');
            String host = colon >= 0 ? hostPort.substring(0, colon) : hostPort;
            if (colon >= 0) port = hostPort.substring(colon + 1);
            if (!isValidHostname(host)) return false;
        }
        return port == null || isValidPort(port);
    }

    private static boolean isValidHostname(String host) {
        if (host.isEmpty()) return false;
        int labelStart = 0;
        for (int i = 0; i <= host.length(); i++) {
            if (i == host.length() || host.charAt(i) == '.') {
                if (i == labelStart) return false;
                labelStart = i + 1;
                continue;
            }
            char ch = host.charAt(i);
            boolean allowed =
                    (ch >= 'a' && ch <= 'z')
                            || (ch >= 'A' && ch <= 'Z')
                            || (ch >= '0' && ch <= '9')
                            || ch == '-'
                            || ch == '_';
            if (!allowed) return false;
        }
        return true;
    }

    private static boolean isValidPort(String port) {
        if (port.isEmpty()) return false;
        int value = 0;
        for (int i = 0; i < port.length(); i++) {
            char ch = port.charAt(i);
            if (ch < '0' || ch > '9') return false;
            value = value * 10 + (ch - '0');
            if (value > 65535) return false;
        }
        return value >= 1;
    }

    private static boolean isValidIpv6Literal(String literal) {
        if (literal.isEmpty()) return false;
        int compression = literal.indexOf("::");
        if (compression >= 0 && literal.indexOf("::", compression + 1) >= 0) return false;
        String left = compression >= 0 ? literal.substring(0, compression) : literal;
        String right = compression >= 0 ? literal.substring(compression + 2) : "";
        int groups = 0;
        if (!left.isEmpty()) {
            String[] parts = left.split(":", -1);
            for (int i = 0; i < parts.length; i++) {
                String part = parts[i];
                boolean last = i == parts.length - 1 && right.isEmpty();
                if (last && part.indexOf('.') >= 0) {
                    if (!isValidIpv4(part)) return false;
                    groups += 2;
                } else {
                    if (!isHexGroup(part)) return false;
                    groups++;
                }
            }
        }
        if (!right.isEmpty()) {
            String[] parts = right.split(":", -1);
            for (int i = 0; i < parts.length; i++) {
                String part = parts[i];
                if (i == parts.length - 1 && part.indexOf('.') >= 0) {
                    if (!isValidIpv4(part)) return false;
                    groups += 2;
                } else {
                    if (!isHexGroup(part)) return false;
                    groups++;
                }
            }
        }
        if (compression >= 0) return groups <= 7;
        return groups == 8;
    }

    private static boolean isHexGroup(String group) {
        if (group.isEmpty() || group.length() > 4) return false;
        for (int i = 0; i < group.length(); i++) {
            char ch = group.charAt(i);
            boolean hex =
                    (ch >= '0' && ch <= '9')
                            || (ch >= 'a' && ch <= 'f')
                            || (ch >= 'A' && ch <= 'F');
            if (!hex) return false;
        }
        return true;
    }

    private static boolean isValidIpv4(String value) {
        String[] octets = value.split("\\.", -1);
        if (octets.length != 4) return false;
        for (String octet : octets) {
            if (octet.isEmpty() || octet.length() > 3) return false;
            int number = 0;
            for (int i = 0; i < octet.length(); i++) {
                char ch = octet.charAt(i);
                if (ch < '0' || ch > '9') return false;
                number = number * 10 + (ch - '0');
            }
            if (number > 255) return false;
        }
        return true;
    }

    private static boolean containsDigit(String value) {
        for (int i = 0; i < value.length(); i++) {
            char ch = value.charAt(i);
            if (ch >= '0' && ch <= '9') return true;
        }
        return false;
    }
}
