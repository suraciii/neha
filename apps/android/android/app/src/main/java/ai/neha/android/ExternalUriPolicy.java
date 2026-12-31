package ai.neha.android;

import java.net.URI;
import java.net.URISyntaxException;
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
        URI parsed;
        try {
            parsed = new URI(rawUri);
        } catch (URISyntaxException ex) {
            return false;
        }
        if (parsed.isOpaque()) return false;
        String host = parsed.getHost();
        return host != null && !host.isEmpty();
    }

    private static boolean containsDigit(String value) {
        for (int i = 0; i < value.length(); i++) {
            char ch = value.charAt(i);
            if (ch >= '0' && ch <= '9') return true;
        }
        return false;
    }
}
