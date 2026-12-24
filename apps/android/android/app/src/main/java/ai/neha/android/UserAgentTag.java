package ai.neha.android;

/**
 * Appends the shell's read-only identity to a WebView user agent.
 *
 * <p>Plain Java so the rule is unit-tested without Android. The tag is
 * {@code NehaAndroid/<version>}; the version keeps only ASCII letters, digits,
 * dots, underscores, and dashes (at most {@value #MAX_VERSION_LENGTH} of them,
 * or {@code unknown} when nothing is left), and no control character or line
 * break can survive into the result, so the Space bridge's header checks
 * accept the agent on every download.
 */
final class UserAgentTag {

    static final String TAG = "NehaAndroid/";
    static final String UNKNOWN_VERSION = "unknown";
    static final int MAX_VERSION_LENGTH = 32;

    private UserAgentTag() {}

    /**
     * The Space WebView's user agent: {@code base}, a space, and the tag. An
     * agent that already carries the tag is returned as is, and an empty
     * {@code base} yields the tag alone.
     */
    static String appendTag(String userAgent, String rawVersion) {
        String base = userAgent == null ? "" : withoutLineBreaks(userAgent).trim();
        if (base.contains(TAG)) return base;
        String tag = TAG + version(rawVersion);
        return base.isEmpty() ? tag : base + " " + tag;
    }

    /** The tag's version part: only safe characters, never empty. */
    static String version(String rawVersion) {
        StringBuilder kept = new StringBuilder();
        if (rawVersion != null) {
            for (int index = 0; index < rawVersion.length() && kept.length() < MAX_VERSION_LENGTH; index++) {
                char character = rawVersion.charAt(index);
                if (isVersionCharacter(character)) kept.append(character);
            }
        }
        return kept.length() == 0 ? UNKNOWN_VERSION : kept.toString();
    }

    private static boolean isVersionCharacter(char character) {
        return (character >= '0' && character <= '9')
            || (character >= 'a' && character <= 'z')
            || (character >= 'A' && character <= 'Z')
            || character == '.'
            || character == '_'
            || character == '-';
    }

    /** Drops every control character and Unicode line separator from {@code value}. */
    private static String withoutLineBreaks(String value) {
        StringBuilder kept = new StringBuilder(value.length());
        for (int index = 0; index < value.length(); index++) {
            char character = value.charAt(index);
            if (!Character.isISOControl(character)
                && character != '\u2028'
                && character != '\u2029') {
                kept.append(character);
            }
        }
        return kept.toString();
    }
}
