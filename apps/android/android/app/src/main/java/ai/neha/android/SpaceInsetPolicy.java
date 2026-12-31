package ai.neha.android;

/**
 * Pure-Java policy for the Space WebView's edge-to-edge top inset and update
 * banner intersection.
 *
 * <p>Android's WebView window-inset support table covers system bars and
 * display cutouts for every WebView at milestone 144. Until then the shell
 * keeps the Space WebView below the status bar, as it always has. On 144+ the
 * Space container releases its top padding and hands the WebView the union of
 * the system-bar and display-cutout insets (the larger value per side, never
 * their sum). The container still consumes the left and right edges natively,
 * so those edges are cleared when the insets are re-dispatched; unconsumed
 * edges keep their real values. The bottom edge follows the caller's
 * {@code consumeBottomInset} rule, and IME insets are left untouched.
 *
 * <p>When the update banner is visible above the WebView, native padding keeps
 * the top safe area, and the WebView receives only the part of the top inset
 * that still intersects its actual bounds.
 */
final class SpaceInsetPolicy {

    /**
     * Android System WebView milestone where system bars and display cutouts
     * apply to every WebView (not only full-screen ones). M136 covers
     * full-screen WebViews, M139 covers IME visual-viewport resizing for every
     * WebView, and M144 covers system bars/cutouts for every WebView.
     */
    static final int WEBVIEW_MAJOR_FOR_ALL_WEBVIEW_SYSTEM_BARS = 144;

    private SpaceInsetPolicy() {}

    /** Immutable four-side inset values in physical pixels. */
    static final class Edges {
        final int left;
        final int top;
        final int right;
        final int bottom;

        Edges(int left, int top, int right, int bottom) {
            this.left = left;
            this.top = top;
            this.right = right;
            this.bottom = bottom;
        }

        static Edges zero() {
            return new Edges(0, 0, 0, 0);
        }

        /** Per-side maximum of two inset sets; never their sum. */
        static Edges max(Edges first, Edges second) {
            Edges a = first == null ? zero() : first;
            Edges b = second == null ? zero() : second;
            return new Edges(
                Math.max(0, Math.max(a.left, b.left)),
                Math.max(0, Math.max(a.top, b.top)),
                Math.max(0, Math.max(a.right, b.right)),
                Math.max(0, Math.max(a.bottom, b.bottom))
            );
        }
    }

    /** Container padding and the insets re-dispatched to the WebView. */
    static final class Plan {
        final Edges containerPadding;
        final Edges webViewInsets;

        Plan(Edges containerPadding, Edges webViewInsets) {
            this.containerPadding = containerPadding;
            this.webViewInsets = webViewInsets;
        }
    }

    /**
     * Parses the leading numeric major version of a System WebView version
     * name such as {@code 144.0.7559.132}; anything unusable returns 0 and
     * therefore stays on the native top-inset fallback.
     */
    static int webViewMajorVersion(String versionName) {
        if (versionName == null) return 0;
        int index = 0;
        int length = versionName.length();
        while (index < length && !isAsciiDigit(versionName.charAt(index))) {
            index++;
        }
        if (index >= length) return 0;
        int start = index;
        while (index < length && isAsciiDigit(versionName.charAt(index))) {
            index++;
        }
        try {
            return Integer.parseInt(versionName.substring(start, index));
        } catch (NumberFormatException overflow) {
            return 0;
        }
    }

    private static boolean isAsciiDigit(char character) {
        return character >= '0' && character <= '9';
    }

    /** Whether this WebView is known to deliver real system-bar/cutout env(). */
    static boolean supportsSpaceTopRelease(String versionName) {
        return webViewMajorVersion(versionName) >= WEBVIEW_MAJOR_FOR_ALL_WEBVIEW_SYSTEM_BARS;
    }

    /**
     * Resolves the Space shell padding and the insets handed to the Space
     * WebView.
     *
     * @param systemBars the system-bars inset edges
     * @param cutout the display-cutout inset edges
     * @param releaseTop true only on the supported Space path when the top
     *     edge is released to the WebView (not on overlays or the fallback)
     * @param bannerVisible whether the update banner occupies the top of the
     *     Space shell
     * @param bannerBlockPx the height of the banner and divider when visible
     * @param shellTopInWindowPx the shell's top position in the window
     * @param consumeBottomInset the existing overlay rule: true consumes the
     *     bottom bar in the container, false leaves it to the WebView
     */
    static Plan resolve(
        Edges systemBars,
        Edges cutout,
        boolean releaseTop,
        boolean bannerVisible,
        int bannerBlockPx,
        int shellTopInWindowPx,
        boolean consumeBottomInset
    ) {
        Edges bars = Edges.max(systemBars, cutout);
        int containerLeft = bars.left;
        int containerRight = bars.right;
        int containerTop = releaseTop ? (bannerVisible ? bars.top : 0) : bars.top;
        int containerBottom = consumeBottomInset ? bars.bottom : 0;

        int webViewLeft = Math.max(0, bars.left - containerLeft);
        int webViewRight = Math.max(0, bars.right - containerRight);
        int webViewBottom = Math.max(0, bars.bottom - containerBottom);
        int webViewTop;
        if (releaseTop) {
            int block = bannerVisible ? Math.max(0, bannerBlockPx) : 0;
            int webViewTopInWindow = Math.max(0, shellTopInWindowPx) + containerTop + block;
            webViewTop = remainingTopInset(bars.top, webViewTopInWindow);
        } else {
            webViewTop = Math.max(0, bars.top - containerTop);
        }
        return new Plan(
            new Edges(containerLeft, containerTop, containerRight, containerBottom),
            new Edges(webViewLeft, webViewTop, webViewRight, webViewBottom)
        );
    }

    /** Top inset still intersecting a WebView whose top edge is at the given window y. */
    static int remainingTopInset(int topInsetPx, int webViewTopInWindowPx) {
        if (topInsetPx <= 0) return 0;
        return Math.max(0, topInsetPx - Math.max(0, webViewTopInWindowPx));
    }
}
