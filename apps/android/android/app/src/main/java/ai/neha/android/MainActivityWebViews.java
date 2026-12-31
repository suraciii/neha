package ai.neha.android;

import android.content.Context;
import android.os.Build;
import android.view.View;
import android.webkit.CookieManager;
import android.webkit.WebSettings;
import android.webkit.WebView;
import androidx.core.graphics.Insets;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowInsetsCompat;

/**
 * Shared security hardening and system-bar inset configuration for the
 * non-Capacitor WebViews owned by {@link MainActivity} (Space, deployment-root
 * overlay, and OAuth/MCP sign-in overlay).
 */
final class MainActivityWebViews {

    enum Role {
        SPACE,
        ROOT_OVERLAY,
        AUTH_OVERLAY
    }

    private MainActivityWebViews() {}

    /** Dynamic inputs for the Space container's inset policy. */
    interface SpaceInsetSource {
        boolean releaseTop();

        boolean bannerVisible();

        int bannerBlockHeightPx();

        int shellTopInWindowPx();

        void onTopInset(int topInsetPx);
    }

    /**
     * Applies Neha's hardened {@link WebSettings} baseline, cookie policy, and
     * role-specific capabilities to a plain WebView with no native bridge.
     */
    static void configure(Context context, WebView view, Role role, int backgroundColor) {
        WebSettings settings = view.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        if (role != Role.AUTH_OVERLAY) settings.setDatabaseEnabled(true);
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        settings.setAllowFileAccessFromFileURLs(false);
        settings.setAllowUniversalAccessFromFileURLs(false);
        settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        settings.setSupportMultipleWindows(role == Role.SPACE);
        settings.setJavaScriptCanOpenWindowsAutomatically(false);
        settings.setMediaPlaybackRequiresUserGesture(true);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            settings.setSafeBrowsingEnabled(true);
        }
        if (role == Role.SPACE) {
            // Only the Space page receives the shell version tag; the auth
            // window and the root overlay keep the plain WebView agent.
            String agent = settings.getUserAgentString();
            if (agent == null || agent.trim().isEmpty()) {
                agent = WebSettings.getDefaultUserAgent(context);
            }
            settings.setUserAgentString(UserAgentTag.appendTag(agent, BuildConfig.VERSION_NAME));
        }
        view.setBackgroundColor(backgroundColor);
        CookieManager.getInstance().setAcceptThirdPartyCookies(view, false);
    }

    private static SpaceInsetPolicy.Edges toEdges(Insets insets) {
        if (insets == null) return SpaceInsetPolicy.Edges.zero();
        return new SpaceInsetPolicy.Edges(insets.left, insets.top, insets.right, insets.bottom);
    }

    /**
     * Applies system-bar and display-cutout insets to a full-screen container.
     * When {@code consumeBottomInset} is false, the container takes top and
     * horizontal bars while leaving the bottom bar and IME for its child
     * WebView. Root and sign-in overlays keep this native avoidance.
     */
    static void applySystemBarInsets(View container, boolean consumeBottomInset) {
        int mask = WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout();
        ViewCompat.setOnApplyWindowInsetsListener(
            container,
            (view, insets) -> {
                SpaceInsetPolicy.Plan plan = SpaceInsetPolicy.resolve(
                    toEdges(insets.getInsets(WindowInsetsCompat.Type.systemBars())),
                    toEdges(insets.getInsets(WindowInsetsCompat.Type.displayCutout())),
                    false,
                    false,
                    0,
                    0,
                    consumeBottomInset
                );
                SpaceInsetPolicy.Edges padding = plan.containerPadding;
                view.setPadding(padding.left, padding.top, padding.right, padding.bottom);
                SpaceInsetPolicy.Edges webView = plan.webViewInsets;
                return new WindowInsetsCompat.Builder(insets)
                    .setInsets(mask, Insets.of(webView.left, webView.top, webView.right, webView.bottom))
                    .build();
            }
        );
    }

    /**
     * Applies the Space path's edge-to-edge insets: the container releases its
     * top padding on supported WebViews and hands the WebView the union of
     * system-bar and cutout insets, while still consuming left/right natively
     * and preserving the bottom and IME rules of {@link #applySystemBarInsets}.
     * IME and other inset types are copied unchanged; Capacitor's SystemBars
     * plugin owns the DecorView IME padding and IME visual-viewport handling.
     */
    static void applySpaceSystemBarInsets(View container, SpaceInsetSource source) {
        int mask = WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout();
        ViewCompat.setOnApplyWindowInsetsListener(
            container,
            (view, insets) -> {
                SpaceInsetPolicy.Plan plan = SpaceInsetPolicy.resolve(
                    toEdges(insets.getInsets(WindowInsetsCompat.Type.systemBars())),
                    toEdges(insets.getInsets(WindowInsetsCompat.Type.displayCutout())),
                    source.releaseTop(),
                    source.bannerVisible(),
                    source.bannerBlockHeightPx(),
                    source.shellTopInWindowPx(),
                    false
                );
                SpaceInsetPolicy.Edges padding = plan.containerPadding;
                view.setPadding(padding.left, padding.top, padding.right, padding.bottom);
                SpaceInsetPolicy.Edges webView = plan.webViewInsets;
                source.onTopInset(webView.top);
                return new WindowInsetsCompat.Builder(insets)
                    .setInsets(mask, Insets.of(webView.left, webView.top, webView.right, webView.bottom))
                    .build();
            }
        );
    }
}
