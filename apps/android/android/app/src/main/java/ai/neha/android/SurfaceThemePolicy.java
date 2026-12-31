package ai.neha.android;

import java.util.Locale;
import java.util.Map;

/**
 * Pure-Java rules for matching the shell's system-bar icon appearance and
 * top-inset fallback to the visible page's resolved theme.
 *
 * <p>The Space page names its resolved theme on {@code document.documentElement}
 * ({@code data-theme="light|dark"}) and exposes {@code --safe-top:
 * env(safe-area-inset-top, 0px)}. The shell reads those values through
 * {@code evaluateJavascript}; no native bridge is exposed to the page.
 */
final class SurfaceThemePolicy {

    private SurfaceThemePolicy() {}

    enum ResolvedTheme {
        LIGHT,
        DARK,
        UNKNOWN
    }

    /** Parsed page probe: resolved theme and the computed --safe-top value. */
    static final class PageProbe {
        final ResolvedTheme theme;
        final String safeTopCss;

        PageProbe(ResolvedTheme theme, String safeTopCss) {
            this.theme = theme;
            this.safeTopCss = safeTopCss == null ? "" : safeTopCss.trim();
        }
    }

    /**
     * Parses the evaluateJavascript result of the shell's probe script. The
     * script returns a JSON string containing {@code {theme, safeTop}}; the
     * WebView wraps that string in another JSON string literal.
     */
    static PageProbe parseProbeResult(String jsResult) {
        if (jsResult == null) return null;
        try {
            Object outer = JsonValues.parse(jsResult);
            if (!(outer instanceof String)) return null;
            Map<String, Object> payload = JsonValues.parseObject((String) outer);
            Object theme = payload.get("theme");
            Object safeTop = payload.get("safeTop");
            if (!(theme instanceof String) || !(safeTop instanceof String)) return null;
            return new PageProbe(parseDocumentTheme((String) theme), (String) safeTop);
        } catch (IllegalArgumentException malformed) {
            return null;
        }
    }

    /** Resolves the document's data-theme attribute; anything else is unknown. */
    static ResolvedTheme parseDocumentTheme(String value) {
        if (value == null) return ResolvedTheme.UNKNOWN;
        String normalized = value.trim().toLowerCase(Locale.ROOT);
        if ("light".equals(normalized)) return ResolvedTheme.LIGHT;
        if ("dark".equals(normalized)) return ResolvedTheme.DARK;
        return ResolvedTheme.UNKNOWN;
    }

    /**
     * Light status/navigation bar appearance means dark icons on light paper.
     * An unknown page theme keeps the host's system theme pairing.
     */
    static boolean lightSystemBarIcons(ResolvedTheme theme, boolean systemNight) {
        if (theme == ResolvedTheme.LIGHT) return true;
        if (theme == ResolvedTheme.DARK) return false;
        return !systemNight;
    }

    /**
     * Whether the page's computed --safe-top confirms it received the top
     * inset. With no top inset there is nothing to confirm. A real system bar
     * must produce a positive CSS length, not 0 or an unresolved env() token.
     */
    static boolean isSafeTopReadingValid(int topInsetPx, String safeTopCss) {
        if (topInsetPx <= 0) return true;
        if (safeTopCss == null) return false;
        String value = safeTopCss.trim().toLowerCase(Locale.ROOT);
        if (!value.endsWith("px")) return false;
        String number = value.substring(0, value.length() - 2).trim();
        if (number.isEmpty()) return false;
        try {
            double parsed = Double.parseDouble(number);
            return Double.isFinite(parsed) && parsed > 0;
        } catch (NumberFormatException invalid) {
            return false;
        }
    }

    /**
     * Whether a parsed probe allows releasing the Space top edge: the page
     * must name a resolved theme and, when the WebView is asked to overlap a
     * real top inset, report a positive --safe-top reading.
     */
    static boolean allowsTopRelease(int topInsetPx, PageProbe probe) {
        if (probe == null) return false;
        if (probe.theme == ResolvedTheme.UNKNOWN) return false;
        if (probe.safeTopCss.isEmpty()) return false;
        return isSafeTopReadingValid(topInsetPx, probe.safeTopCss);
    }
}
