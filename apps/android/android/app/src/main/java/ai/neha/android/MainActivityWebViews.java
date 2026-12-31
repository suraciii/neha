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

    /**
     * Applies system-bar and display-cutout insets to a full-screen container.
     * When {@code consumeBottomInset} is false, the container takes top and
     * horizontal bars while leaving the bottom bar and IME for its child WebView.
     */
    static void applySystemBarInsets(View container, boolean consumeBottomInset) {
        int mask = WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout();
        ViewCompat.setOnApplyWindowInsetsListener(
            container,
            (view, insets) -> {
                Insets bars = insets.getInsets(mask);
                view.setPadding(bars.left, bars.top, bars.right, consumeBottomInset ? bars.bottom : 0);
                return new WindowInsetsCompat.Builder(insets)
                    .setInsets(mask, Insets.of(0, 0, 0, consumeBottomInset ? 0 : bars.bottom))
                    .build();
            }
        );
    }
}
