package ai.neha.android;

import android.graphics.Bitmap;
import android.net.Uri;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import java.util.Locale;

/**
 * The browser boundary for the Space's own page.
 *
 * <p>The page is loaded in a plain WebView, without Capacitor's bridge, so the
 * Space can use its own client and session but cannot reach the shell's native
 * operations. A navigation outside the saved Space belongs to the system.
 */
final class SpaceWebViewClient extends WebViewClient {

    private final MainActivity activity;
    private boolean failedMainFrame;

    SpaceWebViewClient(MainActivity activity) {
        this.activity = activity;
    }

    @Override
    public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
        if (!activity.isSpaceRequested()) return true;
        Uri url = request.getUrl();
        String scheme = lower(url.getScheme());
        if (scheme.equals("http") || scheme.equals("https")) {
            String target = url.toString();
            if (activity.isSpaceAddress(target)) {
                if (request.isForMainFrame()) {
                    String activeOrigin = activity.activeSpaceOrigin();
                    String provider = OidcHandoff.extractOAuthStartProvider(activeOrigin, target);
                    if (provider != null) {
                        activity.startCustomTabsOAuth(activeOrigin, provider, activeOrigin + "/", false);
                        return true;
                    }
                }
                return false;
            }
            if (request.isForMainFrame()) {
                String rootOrigin = activity.activeRootOrigin();
                if (rootOrigin != null && SpaceBootstrap.isSpaceToRootTarget(rootOrigin, target)) {
                    activity.openRoot(rootOrigin, target);
                    return true;
                }
            }
            if (activity.isBlockedCanonical(target)) {
                activity.showError();
                return true;
            }
            if (!request.isForMainFrame()) return true;
            activity.openExternal(url);
            return true;
        }
        if (scheme.equals("about")) return false;
        if (!request.isForMainFrame()) return true;
        activity.openExternal(url);
        return true;
    }

    @Override
    public void onPageStarted(WebView view, String url, Bitmap favicon) {
        if (!activity.isSpaceRequested()) return;
        if (url == null) return;
        Uri uri = Uri.parse(url);
        String scheme = lower(uri.getScheme());
        if ((scheme.equals("http") || scheme.equals("https")) && activity.isBlockedCanonical(url)) {
            view.stopLoading();
            activity.showError();
            return;
        }
        if ((scheme.equals("http") || scheme.equals("https")) && !activity.isSpaceAddress(url)) {
            String rootOrigin = activity.activeRootOrigin();
            if (rootOrigin != null && SpaceBootstrap.isSpaceToRootTarget(rootOrigin, url)) {
                view.stopLoading();
                activity.openRoot(rootOrigin, url);
                return;
            }
            // Android does not deliver a main-frame POST to
            // shouldOverrideUrlLoading. Stop the page before its content can
            // replace the client, hand the address to the system, and put the
            // last Space page back. The remote WebView has no native bridge,
            // so a POST the WebView already sent cannot reach shell operations.
            view.stopLoading();
            activity.openExternal(uri);
            activity.restoreSpace(view);
            return;
        }
        failedMainFrame = false;
        activity.onSpacePageStarted(url);
    }

    @Override
    public void onPageFinished(WebView view, String url) {
        if (failedMainFrame) return;
        activity.onSpacePageFinished(url);
    }

    @Override
    public void onPageCommitVisible(WebView view, String url) {
        super.onPageCommitVisible(view, url);
        if (failedMainFrame) return;
        activity.onSpacePageCommitVisible(url);
    }

    @Override
    public void onReceivedError(WebView view, WebResourceRequest request, WebResourceError error) {
        if (!request.isForMainFrame()) return;
        if (!activity.isSpaceRequest(request.getUrl().toString())) return;
        failedMainFrame = true;
        activity.showError();
    }

    @Override
    public void onReceivedHttpError(
        WebView view,
        WebResourceRequest request,
        WebResourceResponse errorResponse
    ) {
        if (!request.isForMainFrame()) return;
        String url = request.getUrl().toString();
        DirectSession direct = activity.directSession();
        boolean directRefusal = errorResponse.getStatusCode() == 403
            && direct != null && direct.isBridgePage(url, activity.activeSpaceOrigin());
        if (errorResponse.getStatusCode() < 500 && !directRefusal) return;
        if (!activity.isSpaceRequest(url)) return;
        failedMainFrame = true;
        activity.showError();
    }

    private static String lower(String value) {
        return value == null ? "" : value.toLowerCase(Locale.ROOT);
    }
}
