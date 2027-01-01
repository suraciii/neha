package ai.neha.android;

import android.net.Uri;
import android.webkit.WebResourceRequest;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import java.util.Locale;

/**
 * The one window in which a provider sign-in may cross origins.
 *
 * <p>The MCP sign-in starts on the Space's own bind page, which sets a nonce
 * cookie, then redirects to the provider and back to the Space's callback. The
 * nonce and the callback must share one cookie jar, so this window shares the
 * app's CookieManager but has no native bridge. It only opens after a same-origin
 * sign-in page asked for it; an ordinary external popup goes to the browser.
 * A ticketed MCP bind URL is handed to Chrome Custom Tabs instead, keeping the
 * system browser's GitHub session and Passkey; a bind URL without a ticket
 * keeps the in-app flow.
 */
final class AuthWebViewClient extends WebViewClient {

    private final MainActivity activity;
    private boolean sawSignIn;
    private boolean handedOff;
    private boolean handoffAttempted;

    AuthWebViewClient(MainActivity activity) {
        this.activity = activity;
    }

    @Override
    public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
        Uri url = request.getUrl();
        String scheme = lower(url.getScheme());
        if (scheme.equals("http") || scheme.equals("https")) {
            String target = url.toString();
            if (activity.isSpaceAddress(target)) {
                if (request.isForMainFrame() && !handedOff && !handoffAttempted) {
                    String handoff = McpSignInHandoff.androidBindUrl(target);
                    if (handoff != null) {
                        handoffAttempted = true;
                        if (activity.startMcpSignInInBrowser(handoff)) {
                            handedOff = true;
                            activity.hideAuthForMcpBrowser();
                            return true;
                        }
                    }
                }
                if (isSignIn(url)) {
                    sawSignIn = true;
                    return false;
                }
                // A same-origin popup that is not a sign-in belongs to the
                // Space's own client, not to this temporary window.
                activity.openInSpace(target);
                activity.closeAuth();
                return true;
            }
            if (sawSignIn) return false;
            String rootOrigin = activity.activeRootOrigin();
            if (request.isForMainFrame()
                    && rootOrigin != null
                    && SpaceBootstrap.isSpaceToRootTarget(rootOrigin, target)) {
                activity.closeAuth();
                activity.openRoot(rootOrigin, target);
                return true;
            }
            if (!request.isForMainFrame()) return true;
            activity.openExternal(url);
            activity.closeAuth();
            return true;
        }
        if (scheme.equals("about")) return false;
        if (!request.isForMainFrame()) return true;
        activity.openExternal(url);
        activity.closeAuth();
        return true;
    }

    @Override
    public void onPageStarted(WebView view, String url, android.graphics.Bitmap favicon) {
        if (handedOff || url == null) return;
        if (sawSignIn) return;
        if (!handoffAttempted && activity.isSpaceAddress(url)) {
            String handoff = McpSignInHandoff.androidBindUrl(url);
            if (handoff != null) {
                handoffAttempted = true;
                if (activity.startMcpSignInInBrowser(handoff)) {
                    handedOff = true;
                    view.stopLoading();
                    activity.hideAuthForMcpBrowser();
                    return;
                }
            }
        }
        Uri uri = Uri.parse(url);
        String scheme = lower(uri.getScheme());
        if ((scheme.equals("http") || scheme.equals("https")) && !activity.isSpaceAddress(url)) {
            view.stopLoading();
            String rootOrigin = activity.activeRootOrigin();
            if (rootOrigin != null && SpaceBootstrap.isSpaceToRootTarget(rootOrigin, url)) {
                activity.closeAuth();
                activity.openRoot(rootOrigin, url);
                return;
            }
            activity.openExternal(uri);
            activity.closeAuth();
        }
    }

    @Override
    public void onPageFinished(WebView view, String url) {
        super.onPageFinished(view, url);
        activity.onOverlayPageFinished(view);
        if (!sawSignIn || url == null) return;
        Uri uri = Uri.parse(url);
        if (activity.isSpaceAddress(url) && isSignIn(uri) && !isBind(uri)) {
            // The Space answered the callback with its fixed finished or
            // failed page. The client polls the sign-in's status; close the
            // temporary window after the page has had a moment to render.
            view.postDelayed(() -> {
                if (activity.isAuth(view)) activity.closeAuth();
            }, 1200);
        }
    }

    private static boolean isSignIn(Uri url) {
        String path = url.getPath();
        return path != null && path.startsWith(Endpoints.Space.MCP_SIGNIN + "/");
    }

    private static boolean isBind(Uri url) {
        String path = url.getPath();
        return path != null && path.endsWith("/bind");
    }

    private static String lower(String value) {
        return value == null ? "" : value.toLowerCase(Locale.ROOT);
    }
}
