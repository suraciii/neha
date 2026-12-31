package ai.neha.android;

import java.net.URI;
import java.net.URISyntaxException;

/**
 * Pure-Java navigation, back-stack, and deployment-root handoff rules shared
 * by {@link MainActivity}.
 *
 * <p>Keeps the multi-surface Back precedence, custom-domain handoff ownership
 * checks, Space address classification, and one-time {@code /__auth} URL
 * sanitization testable without Android's WebView or Activity framework.
 */
final class SpaceNavigationPolicy {

    private SpaceNavigationPolicy() {}

    /** Immediate action for Android's Back button across the shell's four surfaces. */
    enum BackAction {
        CLOSE_AUTH,
        ROOT_GO_BACK,
        CLOSE_ROOT_AND_RETURN,
        SHOW_CHOOSER,
        EVALUATE_CHOOSER_BACK,
        EVALUATE_CONSOLE_BACK,
        EVALUATE_SPACE_ROOT_STATE,
        FINISH
    }

    /** Resolution after evaluating {@code CONSOLE_BACK_JS} in the Space WebView. */
    enum ConsoleBackAction {
        IGNORE,
        HISTORY_BACK,
        WEBVIEW_GO_BACK,
        LOAD_SPACE_ROOT,
        SHOW_CHOOSER
    }

    /** Resolution after evaluating {@code ROOT_STATE_JS} in the Space WebView. */
    enum SpaceRootBackAction {
        HISTORY_BACK,
        SHOW_CHOOSER,
        FINISH
    }

    /** Where closing the deployment-root overlay should land. */
    enum RootCloseTarget {
        RESTORE_SPACE,
        SHOW_CHOOSER
    }

    static BackAction resolveBackAction(
        boolean authOpen,
        boolean rootOpen,
        boolean rootCanGoBack,
        boolean localVisible,
        String localShownUrl,
        String localBaseUrl,
        boolean spaceVisible,
        String spaceShownUrl,
        SpaceList spaces
    ) {
        if (authOpen) return BackAction.CLOSE_AUTH;
        if (rootOpen) {
            return rootCanGoBack ? BackAction.ROOT_GO_BACK : BackAction.CLOSE_ROOT_AND_RETURN;
        }
        if (localVisible) {
            return isLocalPage(localShownUrl, localBaseUrl, "/error.html")
                ? BackAction.SHOW_CHOOSER
                : BackAction.EVALUATE_CHOOSER_BACK;
        }
        if (spaceVisible) {
            if (spaceShownUrl == null) return BackAction.FINISH;
            String activeOrigin = spaces == null ? null : spaces.activeOrigin();
            SpaceBootstrap bootstrap = spaces == null ? null : spaces.bootstrapOf(activeOrigin);
            return SpaceBootstrap.isConsolePage(activeOrigin, bootstrap, spaceShownUrl)
                ? BackAction.EVALUATE_CONSOLE_BACK
                : BackAction.EVALUATE_SPACE_ROOT_STATE;
        }
        return BackAction.FINISH;
    }

    static ConsoleBackAction resolveConsoleBackResult(
        String expectedUrl,
        String currentUrl,
        String jsResult,
        boolean canGoBack,
        String activeOrigin
    ) {
        if (expectedUrl == null || !expectedUrl.equals(currentUrl)) return ConsoleBackAction.IGNORE;
        if ("true".equals(jsResult)) return ConsoleBackAction.HISTORY_BACK;
        if (canGoBack) return ConsoleBackAction.WEBVIEW_GO_BACK;
        return activeOrigin != null ? ConsoleBackAction.LOAD_SPACE_ROOT : ConsoleBackAction.SHOW_CHOOSER;
    }

    static SpaceRootBackAction resolveSpaceRootBackResult(String jsResult, String activeOrigin) {
        if (!"true".equals(jsResult)) return SpaceRootBackAction.HISTORY_BACK;
        return activeOrigin != null ? SpaceRootBackAction.SHOW_CHOOSER : SpaceRootBackAction.FINISH;
    }

    static RootCloseTarget resolveRootCloseTarget(boolean spaceCommitted, boolean spaceRequested) {
        return spaceCommitted && spaceRequested
            ? RootCloseTarget.RESTORE_SPACE
            : RootCloseTarget.SHOW_CHOOSER;
    }

    /** Whether {@code shownUrl} is the bundled local page at {@code expectedPath}. */
    static boolean isLocalPage(String shownUrl, String localBaseUrl, String expectedPath) {
        if (shownUrl == null || localBaseUrl == null || expectedPath == null) return false;
        if (!SpaceAddress.sameOrigin(shownUrl, localBaseUrl)) return false;
        try {
            return expectedPath.equals(new URI(shownUrl).getPath());
        } catch (URISyntaxException invalid) {
            return false;
        }
    }

    /** Returns the active Space's validated deployment root origin, or null. */
    static String activeRootOrigin(SpaceList list) {
        if (list == null) return null;
        String active = list.activeOrigin();
        if (active == null) return null;
        SpaceBootstrap bootstrap = list.bootstrapOf(active);
        if (bootstrap == null || !bootstrap.isSubdomain()) return null;
        String rootOrigin = bootstrap.rootOrigin();
        if (SpaceBootstrap.isDirectSubdomainOf(active, rootOrigin)) return rootOrigin;
        if (bootstrap.isCustomDomain() && SpaceBootstrap.isCustomSpaceOrigin(active, rootOrigin)) {
            return rootOrigin;
        }
        return null;
    }

    /**
     * Whether a deployment root's custom-domain handoff is allowed to target
     * {@code handoff.origin()}. Prevents one deployment from hijacking an
     * already-saved direct, single-origin, unstamped, or foreign Space.
     */
    static boolean canAcceptCustomRootHandoff(
        SpaceList savedSpaces,
        String normalizedRoot,
        SpaceBootstrap.Handoff handoff
    ) {
        if (savedSpaces == null || normalizedRoot == null || handoff == null) return false;
        if (!handoff.isCustomDomain()) return true;
        String handoffOrigin = handoff.origin();
        if (!savedSpaces.contains(handoffOrigin)) return true;
        SpaceBootstrap existing = savedSpaces.bootstrapOf(handoffOrigin);
        return !savedSpaces.isDirect(handoffOrigin)
            && existing != null
            && existing.isSubdomain()
            && normalizedRoot.equals(SpaceBootstrap.normalizeRootOrigin(existing.rootOrigin()));
    }

    /** Whether a fetched bootstrap document mutually attests a custom domain under {@code normalizedRoot}. */
    static boolean isAttestedCustomDomain(SpaceBootstrap attested, String normalizedRoot) {
        return attested != null
            && normalizedRoot != null
            && attested.isSubdomain()
            && attested.isCustomDomain()
            && normalizedRoot.equals(SpaceBootstrap.normalizeRootOrigin(attested.rootOrigin()));
    }

    /** Whether {@code url} is allowed inside the Space WebView for the active Space. */
    static boolean isAllowedSpaceAddress(SpaceList list, String url, boolean isBridgePage) {
        if (list == null || url == null) return false;
        String origin = list.activeOrigin();
        if (origin == null) return false;
        if (SpaceAddress.sameOrigin(url, origin)) return true;
        if (isBridgePage) return true;
        String target = SpaceAddress.originOf(url);
        return target != null
            && SpaceAddress.canonicalLocalRedirect(origin, url)
            && !list.hasHostnameConflict(target);
    }

    /** Whether {@code url} is a canonical loopback redirect blocked by another saved port. */
    static boolean isBlockedCanonicalRedirect(SpaceList list, String url) {
        if (list == null || url == null) return false;
        String origin = list.activeOrigin();
        String target = SpaceAddress.originOf(url);
        return origin != null
            && target != null
            && SpaceAddress.canonicalLocalRedirect(origin, url)
            && list.hasHostnameConflict(target);
    }

    /**
     * Sanitizes a committed or finished Space URL so a one-time
     * {@code /__auth?code=…} handoff URL is never retained for retries or
     * reloads.
     */
    static String sanitizeRetainedSpaceUrl(String url, String fallbackOrigin) {
        if (url == null) return fallbackOrigin == null ? null : fallbackOrigin + "/";
        if (!SpaceBootstrap.isHandoffPath(url)) return url;
        String origin = fallbackOrigin != null ? fallbackOrigin : SpaceAddress.originOf(url);
        return origin == null ? url : origin + "/";
    }
}
